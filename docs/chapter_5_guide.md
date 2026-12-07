# Chapter 5: Going Live — Deploying Our Axum Application (2026 Perspective)

This guide follows the exact progression of **Chapter 5 (Going Live)** in _Zero to Production in Rust_, adapted for **Axum + Tower + modern Rust (2026 edition)**.

Instead of dumping the final architecture all at once, we will build it up step by step—starting from `sqlx` offline mode, moving through multi-stage Docker builds, then hierarchical configuration, and finally Traefik integration for production deployment.

---

## 5.1–5.2 Unknown Unknowns & Deployment Prerequisites

When you deploy a Rust application to production, you will encounter **unknown unknowns**—bugs and failure modes you didn't anticipate. Without proper build tooling and configuration, you are flying blind.

In our case, we're deploying to a self-hosted VPS at `z2p.voidp.uz` behind a **Traefik** reverse proxy that handles domains and SSL termination. This means our application inside the container needs to listen on `0.0.0.0` so Traefik can route traffic to it.

---

## 5.3 `sqlx` Offline Mode

### Step 1: Generate offline query metadata locally

Because Docker build runners do not have network access to our production database, we need to prepare `sqlx` data offline first:

1. Ensure your local DB is running and migrations are applied:
   ```bash
   cargo sqlx migrate run
   ```
2. Generate the offline query metadata:
   ```bash
   cargo sqlx prepare --bin mailsleter
   ```
   *(This creates or updates `sqlx-data.json` in your project root. Commit this file to Git.)*
3. In CI and Docker builds, we set the environment variable to use the offline metadata:
   ```dockerfile
   ENV SQLX_OFFLINE=true
   ```

**Why this matters:** Without `SQLX_OFFLINE=true`, your Docker builds will fail or require a live PostgreSQL instance during the build—neither of which is practical in CI or constrained container environments.

---

## 5.4 Multi-Stage Docker Build with `cargo-chef`

### Step 2: Understanding the three-stage build

Rust builds in Docker can be painfully slow because any change to `src/` invalidates the layer, re-downloading and re-compiling all dependencies.

`cargo-chef` solves this by splitting the build into logical stages:

```mermaid
flowchart TD
    A["Chef Stage: cargo chef prepare<br/>(Generates recipe.json)"] --> B["Planner Stage: cargo chef cook<br/>(Builds and caches external deps)"]
    B --> C["Builder Stage: cargo build --release<br/>(Builds only our app code with SQLX_OFFLINE=true)"]
    C --> D["Runtime Stage: debian:bookworm-slim<br/>(Copies binary + configuration, runs non-root)"]
```

- **Stage 1 (Chef):** Analyzes `Cargo.toml` and `Cargo.lock` to generate a `recipe.json`—a minimal representation of what dependencies you need.
- **Stage 2 (Planner):** Uses `recipe.json` to build and cache all external crates. This layer is **only invalidated when `Cargo.lock` changes**.
- **Stage 3 (Builder):** Compiles your actual application code on top of the cached dependencies.
- **Stage 4 (Runtime):** A lean production image with only the binary and configuration files.

**The key insight:** Edit `src/` and only the Builder stage re-runs. Edit `Cargo.lock` and only the Planner stage re-runs. This gives you near-instant feedback loops during development.

---

## 5.5 Production `Dockerfile`

### Step 3: Building the production Docker image

Here is the production-ready `Dockerfile` optimized for `cargo-chef`, `sqlx`, and modern Axum. We'll build this up incrementally.

```dockerfile
# Stage 1: Base Chef Environment
FROM rust:1.85-slim-bookworm AS chef
RUN cargo install cargo-chef
WORKDIR /app
```

```dockerfile
# Stage 2: Recipe Planner
FROM chef AS planner
COPY . .
# Compute a lock-like recipe file for dependency caching
RUN cargo chef prepare --recipe-path recipe.json
```

```dockerfile
# Stage 3: Builder (Cook dependencies, then compile binary)
FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
# Build dependencies - this layer is cached unless Cargo.lock changes!
RUN cargo chef cook --release --recipe-path recipe.json

# Copy application source code and offline SQL metadata
COPY . .
ENV SQLX_OFFLINE=true
# Build the release binary
RUN cargo build --release --bin mailsleter
```

```dockerfile
# Stage 4: Lean Runtime Environment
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

**Notice the gradual approach:** We start with just the chef setup, then add the planner, then the builder, and finally the runtime stage. Each stage builds on the previous one, and you can verify each stage works before moving on.

**Why `0.0.0.0`?** Since Traefik at `z2p.voidp.uz` will route external traffic to our container, the Axum server inside must bind to `0.0.0.0` (not `127.0.0.1`). Traefik cannot route traffic to a container's loopback address.

---

## 5.6 Hierarchical Configuration

### Step 4: Configuration files for local vs production

We configure the server to adapt cleanly across environments (`local` vs `production`):

```
configuration/
├── base.yaml          # Common default settings (e.g. app port: 8000)
├── local.yaml         # Local dev database host: 127.0.0.1
└── production.yaml    # Production settings: requires_ssl: true
```

#### `src/configuration.rs` — step by step

First, let's see how we read configuration from files and environment variables:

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

**How it works:**
1. `base.yaml` provides defaults (e.g., port: 8000)
2. `production.yaml` or `local.yaml` overrides environment-specific values
3. Environment variables prefixed with `APP_` (with `__` as separator) override everything—this is how Traefik or your orchestration system injects secrets at runtime

---

## 5.7 Axum Server with Traefik-Ready Binding

### Step 5: Binding to `0.0.0.0` for Traefik

In production, Axum must bind to `0.0.0.0` so that Traefik can route external traffic to it:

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

**Key point:** The `application.host` comes from your configuration—`127.0.0.1` for local development, `0.0.0.0` when behind Traefik on `z2p.voidp.uz`. This is controlled via the `APP_APPLICATION_HOST` environment variable or the `production.yaml` configuration file.

---

## 5.8 `Cargo.toml` & Module Structure

### Step 6: Adding dependencies and exporting modules

Add `config` and `serde-aux` to `[dependencies]`, and export `pub mod configuration;` in `src/lib.rs`:

```toml
[dependencies]
config = "0.14"
serde-aux = "4"
```

```rust
// src/lib.rs
pub mod configuration;
pub mod startup;
pub mod telemetry;
// ... other modules
```

---

## 5.9 Key Takeaways for Deployment

1. **Host Binding:** Never hardcode `127.0.0.1` in containers; external reverse proxies (like Traefik, Nginx, or Docker port forwarding) cannot route traffic to container loopback. Use `0.0.0.0` and configure the host via configuration/environment variables.

2. **Fast CI & Docker Builds:** `cargo-chef` guarantees that editing your endpoints won't cause Docker to rebuild `tokio`, `axum`, or `sqlx` from scratch.

3. **Compile-time SQL in CI:** `sqlx prepare` + `SQLX_OFFLINE=true` enables instant verification in Docker/Forgejo CI without provisioning temporary databases.

4. **Environment Isolation:** Secrets are kept out of Git and configuration files, injected via `APP_DATABASE__PASSWORD` at runtime by your container orchestrator (Traefik in our case on `z2p.voidp.uz`).

5. **Traefik Integration:** Since Traefik handles domain routing and SSL termination, your application only needs to worry about listening on `0.0.0.0` and reading its configuration from environment variables or configuration files.