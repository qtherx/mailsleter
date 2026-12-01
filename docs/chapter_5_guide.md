# Chapter 5: Going Live — Deploying Our Axum Application (2026 Perspective)

In **Chapter 5 (Going Live)**, we take the working newsletter application and deploy it to a live cloud environment.

While the original book specifically walked through **DigitalOcean App Platform** using `cargo-chef` and `actix-web`, the core challenges remain universal:
1. Building minimal, secure Docker images for compiled Rust binaries.
2. Compiling queries with **`sqlx` offline mode** without needing a live PostgreSQL instance in the build environment.
3. Multi-stage Docker builds with fast caching (`cargo-chef`).
4. Hierarchical configuration (local vs production) via environment variables and configuration files.
5. Deploying to modern cloud platforms (Self-hosted Dokku/Coolify, Fly.io, Railway, Kubernetes, or DigitalOcean).

---

## 1. High-Level Concepts & Modern 2026 Adaptations

| Topic | In the Book (2022) | Modern Best Practice (2026) |
| :--- | :--- | :--- |
| **Server Binding** | `actix-web` listening on `127.0.0.1:8000` | In Docker/Containers, **must bind to `0.0.0.0`**, not `127.0.0.1`. Axum: `tokio::net::TcpListener::bind("0.0.0.0:8000")`. |
| **Configuration** | `config` crate reading `yaml` | `config` crate reading hierarchical YAML/TOML/JSON + environment variable overrides (e.g. `APP_DATABASE__PASSWORD`). |
| **Secrets & Passwords** | `secrecy` crate | `secrecy` with `ExposeSecret` for building DB connection options dynamically. |
| **Compile-time SQL in CI/Docker** | `cargo sqlx prepare` creating `sqlx-data.json` | `sqlx-data.json` checked into Git. In Docker/CI, `SQLX_OFFLINE=true cargo build` builds without a database connection. |
| **Build Caching** | Multi-stage Docker with `cargo-chef` | Still the **gold standard** for Rust Docker builds. Alternatively, Nix / `crane` container images. |
| **Base Images** | `debian:bullseye-slim` | `debian:bookworm-slim` or `distroless/cc-debian12` or statically linked Alpine with `x86_64-unknown-linux-musl`. |

---

## 2. Docker Architecture with `cargo-chef`

Rust builds in Docker can be painfully slow because any change to `src/` invalidates the layer, re-downloading and re-compiling all dependencies.

`cargo-chef` solves this by splitting the build into:
1. **Compute recipe**: analyzes `Cargo.lock` and `Cargo.toml`.
2. **Cook dependencies**: builds all external crates in isolation (cached layer).
3. **Build application**: only compiles your actual code in `src/`.

```mermaid
flowchart TD
    A["Chef Stage: cargo chef prepare<br>(Generates recipe.json)"] --> B["Planner Stage: cargo chef cook<br>(Builds and caches external deps)"]
    B --> C["Builder Stage: cargo build --release<br>(Builds only our app code with SQLX_OFFLINE=true)"]
    C --> D["Runtime Stage: debian:bookworm-slim<br>(Copies binary + configuration files, runs non-root)"]
```

---

## 3. Step-by-Step Implementation

### Step 1: Handling `sqlx` Offline Mode

Because Docker build runners do not have network access to our production database:
1. Ensure your local DB is running and migrations are applied:
   ```bash
   cargo sqlx migrate run
   ```
2. Generate the offline query metadata:
   ```bash
   cargo sqlx prepare -- --bin mailsleter
   ```
   *(This creates or updates `sqlx-data.json` in your project root. Commit this file to Git).*
3. In CI and Docker builds, we set:
   ```dockerfile
   ENV SQLX_OFFLINE=true
   ```

---

### Step 2: Production Multi-Stage `Dockerfile`

Here is the production-ready `Dockerfile` optimized for `cargo-chef`, `sqlx`, and modern Axum:

```dockerfile
# ---------------------------------------------------
# Stage 1: Base Chef Environment
# ---------------------------------------------------
FROM rust:1.85-slim-bookworm AS chef
RUN cargo install cargo-chef
WORKDIR /app

# ---------------------------------------------------
# Stage 2: Recipe Planner
# ---------------------------------------------------
FROM chef AS planner
COPY . .
# Compute a lock-like recipe file for dependency caching
RUN cargo chef prepare --recipe-path recipe.json

# ---------------------------------------------------
# Stage 3: Builder (Cook dependencies, then compile binary)
# ---------------------------------------------------
FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
# Build dependencies - this layer is cached unless Cargo.lock changes!
RUN cargo chef cook --release --recipe-path recipe.json

# Copy application source code and offline SQL metadata
COPY . .
ENV SQLX_OFFLINE=true
# Build the release binary
RUN cargo build --release --bin mailsleter

# ---------------------------------------------------
# Stage 4: Lean Runtime Environment
# ---------------------------------------------------
FROM debian:bookworm-slim AS runtime

# Install OpenSSL and CA certificates (required for outbound HTTPS & TLS DB connections)
RUN apt-get update -y \
    && apt-get install -y --no-install-recommends openssl ca-certificates \
    && apt-get autoremove -y \
    && apt-get clean -y \
    && rm -rf /var/lib/apt/lists/*

# Run as an unprivileged non-root user for security
RUN useradd -m -u 1000 appuser
USER appuser
WORKDIR /app

# Copy compiled binary and configuration directory
COPY --from=builder /app/target/release/mailsleter mailsleter
COPY configuration configuration

# Axum will read APP_ENVIRONMENT to load configuration/production.yaml
ENV APP_ENVIRONMENT=production

ENTRYPOINT ["./mailsleter"]
```

---

### Step 3: Hierarchical Configuration (`configuration.rs`)

We configure the server to adapt cleanly across environments (`local` vs `production`):

```text
configuration/
├── base.yaml          # Common default settings (e.g. app port: 8000)
├── local.yaml         # Local dev database host: 127.0.0.1
└── production.yaml    # Production settings: requires_ssl: true
```

#### `src/configuration.rs`:
```rust
use secrecy::{Secret, ExposeSecret};
use serde_aux::field_attributes::deserialize_number_from_string;

#[derive(serde::Deserialize, Clone)]
pub struct Settings {
    pub database: DatabaseSettings,
    pub application: ApplicationSettings,
}

#[derive(serde::Deserialize, Clone)]
pub struct ApplicationSettings {
    #[serde(deserialize_with = "deserialize_number_from_string")]
    pub port: u16,
    pub host: String, // "127.0.0.1" for local, "0.0.0.0" for Docker/Prod
}

#[derive(serde::Deserialize, Clone)]
pub struct DatabaseSettings {
    pub username: String,
    pub password: Secret<String>,
    #[serde(deserialize_with = "deserialize_number_from_string")]
    pub port: u16,
    pub host: String,
    pub database_name: String,
    pub require_ssl: bool,
}

pub enum Environment {
    Local,
    Production,
}

impl Environment {
    pub fn as_str(&self) -> &'static str {
        match self {
            Environment::Local => "local",
            Environment::Production => "production",
        }
    }
}

impl TryFrom<String> for Environment {
    type Error = String;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        match s.to_lowercase().as_str() {
            "local" => Ok(Self::Local),
            "production" => Ok(Self::Production),
            other => Err(format!("Unknown environment: {}. Use 'local' or 'production'.", other)),
        }
    }
}

pub fn get_configuration() -> Result<Settings, config::ConfigError> {
    let base_path = std::env::current_dir().expect("Failed to determine current directory");
    let configuration_directory = base_path.join("configuration");

    let environment: Environment = std::env::var("APP_ENVIRONMENT")
        .unwrap_or_else(|_| "local".into())
        .try_into()
        .expect("Failed to parse APP_ENVIRONMENT");

    let environment_filename = format!("{}.yaml", environment.as_str());

    let settings = config::Config::builder()
        // 1. Base default values
        .add_source(config::File::from(configuration_directory.join("base.yaml")))
        // 2. Environment-specific override (e.g. production.yaml)
        .add_source(config::File::from(configuration_directory.join(environment_filename)))
        // 3. Environment variables (e.g. APP_DATABASE__PASSWORD will set database.password)
        .add_source(
            config::Environment::with_prefix("APP")
                .prefix_separator("_")
                .separator("__"),
        )
        .build()?;

    settings.try_deserialize::<Settings>()
}
```

---

### Step 4: Connecting Axum Server in `src/main.rs`

In production, Axum must bind to `0.0.0.0`:

```rust
use mailsleter::configuration::get_configuration;
use mailsleter::startup::run;
use mailsleter::telemetry::{get_subscriber, init_subscriber};
use sqlx::postgres::PgPoolOptions;
use std::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Initialize tracing
    let subscriber = get_subscriber("mailsleter".into(), "info".into(), std::io::stdout);
    init_subscriber(subscriber);

    // 2. Load configuration
    let configuration = get_configuration().expect("Failed to read configuration.");

    // 3. Setup PostgreSQL connection pool
    let connection_pool = PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_secs(2))
        .connect_lazy_with(configuration.database.connect_options());

    // 4. Bind address (e.g. 0.0.0.0:8000 in production, 127.0.0.1:8000 locally)
    let address = format!(
        "{}:{}",
        configuration.application.host, configuration.application.port
    );
    let listener = TcpListener::bind(address)?;

    // 5. Run Axum server
    run(listener, connection_pool)?.await?;

    Ok(())
}
```

---

## 4. `Cargo.toml` & Module Structure Changes

Add `config` and `serde-aux` to [Cargo.toml](file:///home/samandar/Projects/p/mailsleter/Cargo.toml), and export `pub mod configuration;` in `src/lib.rs`:

```toml
[dependencies]
config = "0.14"
serde-aux = "4"
```

---

## 5. Key Takeaways for Deployment

1. **Host Binding:** Never hardcode `127.0.0.1` in containers; external reverse proxies (like Traefik, Nginx, or Docker port forwarding) cannot route traffic to container loopback. Use `0.0.0.0`.
2. **Fast CI & Docker Builds:** `cargo-chef` guarantees that editing your endpoints won't cause Docker to rebuild `tokio`, `axum`, or `sqlx` from scratch.
3. **Compile-time SQL in CI:** `sqlx prepare` + `SQLX_OFFLINE=true` enables instant verification in Docker/Forgejo CI without provisioning temporary databases.
4. **Environment Isolation:** Secrets are kept out of Git and configuration files, injected via `APP_DATABASE__PASSWORD` at runtime by your container orchestrator.
