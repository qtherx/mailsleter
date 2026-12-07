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
   _(This creates or updates `sqlx-data.json` in your project root. Commit this file to Git.)_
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

# Axum will read APP_ENVIRONMENT to load configuration from config.toml + .env
ENV APP_ENVIRONMENT=production

ENTRYPOINT ["./mailsleter"]
```

**Notice the gradual approach:** We start with just the chef setup, then add the planner, then the builder, and finally the runtime stage. Each stage builds on the previous one, and you can verify each stage works before moving on.

**Why `0.0.0.0`?** Since Traefik at `z2p.voidp.uz` will route external traffic to our container, the Axum server inside must bind to `0.0.0.0` (not `127.0.0.1`). Traefik cannot route traffic to a container's loopback address.

---

## 5.6 Hierarchical Configuration

### Step 4: `config.toml` + `.env` — Modern Rust Configuration

We configure the server to adapt cleanly across environments using `config.toml` and environment variables (`.env` file). This is the pattern used in our project:

```
configuration/           # (optional directory for extra config files)
├── config.example.toml  # Example configuration (committed to Git)
└── .env                 # Environment variables (gitignored, overridden at runtime)
```

**`config.toml`** provides typed, hierarchical configuration:

```toml
# config.toml
[app]
host = "127.0.0.1"
port = 8080

[db]
url = "postgres://postgres:voidpostgres@localhost:5432/mailsleter"
```

**`.env`** (gitignored, **local development only**) is used by `sqlx` (`sqlx-cli` and compile-time `sqlx::query!` macros) and optionally for local `APP_*` overrides:

```env
# .env (gitignored — never bake into Docker images!)
DATABASE_URL="postgres://postgres:password@localhost:5432/mailsleter"
```

### How Modern Rust Projects Manage Config Across Environments

A common point of confusion is having both `config.toml` and `.env`. The clean rule of thumb is **separate compile-time/tooling needs from runtime app config**:

| Environment | `config.toml` | `.env` / Env Vars | `sqlx` |
| :--- | :--- | :--- | :--- |
| **Local Dev** | Provides typed defaults (`127.0.0.1:8080`, local DB) | `.env` provides `DATABASE_URL` for `sqlx` CLI & macros | Connects to local Postgres |
| **CI (GitHub / Forgejo)** | Present in repo (or `config.example.toml`) | Not needed for build | `SQLX_OFFLINE=true` uses `.sqlx/` cache |
| **Docker / Compose (Prod)** | Copied into image for non-secret defaults | **Never `COPY .env`**. Inject `APP_*` via `env_file:` or `environment:` | Compiled offline; migrations run at startup or in a job |

**Best practices to avoid deployment & CI issues:**

1. **Add `.env` to both `.gitignore` and `.dockerignore`** — prevents accidentally baking local secrets or `localhost` URLs into your production Docker image.
2. **Use `config.toml` for structure & non-secret defaults, `APP_*` env vars for secrets & environment differences** — in `compose.yaml` (or your orchestrator):
   ```yaml
   services:
     app:
       image: mailsleter:latest
       environment:
         APP_APP__HOST: "0.0.0.0"
         APP_DB__HOST: "postgres"
       env_file:
         - .env.prod # holds APP_DB__PASSWORD=... (never committed)
   ```
3. **Keep `DATABASE_URL` for `sqlx` only** — your Axum app reads `APP_DB__*` via `config` crate, while `sqlx-cli` (`sqlx migrate run`, `sqlx prepare`) reads `DATABASE_URL`. In CI, `SQLX_OFFLINE=true` removes the need for `DATABASE_URL` altogether.

---

## 5.7 `src/configuration.rs` — `config.toml` + `.env` Integration

The project already has a `configuration.rs` that reads from `config.toml` + environment variables:

```rust
use secrecy::ExposeSecret;
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Settings {
    pub app: AppSettings,
    pub db: DBSettings,
}

#[derive(Deserialize)]
pub struct AppSettings {
    pub host: String,
    pub port: u16,
}

#[derive(Deserialize)]
pub struct DBSettings {
    pub username: String,
    pub password: secrecy::SecretString,
    pub port: u16,
    pub host: String,
    pub db_name: String,
}

impl DBSettings {
    pub fn connection_string(&self) -> secrecy::SecretString {
        secrecy::SecretString::from(format!(
            "postgres://{}:{}@{}:{}/{}",
            self.username,
            self.password.expose_secret(),
            self.host,
            self.port,
            self.db_name
        ))
    }
}

pub fn get_configuration() -> Result<Settings, config::ConfigError> {
    let settings = config::Config::builder()
        .add_source(config::File::with_name("config"))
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

1. **`config::File::with_name("config")`** reads `config.toml` from the project root
2. **`config::Environment::with_prefix("APP")`** reads environment variables prefixed with `APP_`, using `__` as separator
   - e.g., `APP_DATABASE__URL` → sets `database.url`
   - e.g., `APP_APP_HOST` → sets `application.host`
3. The `.env` file is automatically picked up by `dotenvy` (if used) or by the Docker runtime

**Result:** Local development uses `config.toml` defaults, production injects secrets via environment variables—no YAML files needed.

---

## 5.8 `Cargo.toml` & Module Structure

### Step 5: Adding dependencies and exporting modules

Add `config` to `[dependencies]`, and export `pub mod configuration;` in `src/lib.rs`:

```toml
[dependencies]
config = "0.15"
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

4. **Environment Isolation:** `config.toml` provides typed defaults; secrets are injected at runtime via `.env` or environment variables by your container orchestrator (Traefik on `z2p.voidp.uz`). No YAML files needed.

5. **Traefik Integration:** Since Traefik handles domain routing and SSL termination, your application only needs to worry about listening on `0.0.0.0` and reading its configuration from `config.toml` + environment variables.

---

## 5.10 Migration from YAML to `config.toml` (If You Have Existing YAML)

If your project currently uses YAML configuration files and you want to migrate to the `config.toml` + `.env` approach:

1. **Remove** `configuration/` directory with YAML files
2. **Update** `config.toml` with your default values
3. **Move** secrets to `.env` (gitignored) and inject at runtime
4. **Update** `configuration.rs` to use `File::with_name("config")` + `Environment::with_prefix("APP")`
5. **Update** all references from `configuration.database.url` to the struct fields from `config.toml`

This migration gives you typed configuration with runtime secret injection—the modern Rust way.


---

## 5.11 What We Built in Practice (Our Own Way)

Theory is clean; production is where every assumption gets tested. Here is the exact setup we ended up with for `mailsleter`, and the real-world pitfalls we solved along the way:

1. **Single `config.toml` at the Project Root (No `configuration/` Directory):**
   Instead of splitting into `base.toml`, `local.toml`, and `production.toml` with `APP_ENVIRONMENT`, we kept a single `config.toml` for local defaults (`127.0.0.1:8082`, `localhost:5432`) and `config.example.toml` committed to Git. `Dockerfile` copies `config.toml` directly to `/app/config.toml`.

2. **Explicit `prefix_separator("_")` in `src/configuration.rs`:**
   In `config` 0.15, calling `Environment::with_prefix("APP").separator("__")` without `.prefix_separator("_")` expects `APP__DB__HOST` instead of `APP_DB__HOST`. Adding `.prefix_separator("_")` ensures `APP_APP__HOST` and `APP_DB__HOST` map cleanly to `app.host` and `db.host`.

3. **`.dockerignore` for Clean, Fast Builds:**
   We excluded `.env` (never bake local secrets into images) and `.cargo/` (our local `.cargo/config.toml` uses `clang` + `mold`, which aren't installed in `rust:1.99-slim-bookworm` and would break `cargo chef cook`).

4. **Docker Compose + Postgres 18:**
   - Postgres 18+ stores data in a versioned subdirectory, so `compose.yml` mounts `postgres_data:/var/lib/postgresql` instead of `/var/lib/postgresql/data`.
   - Host port mapping (`5452:5432`) only affects host access; inside the Compose network, `app` still connects to `postgres:5432` via `APP_DB__HOST=postgres` and `APP_DB__PORT=5432`.

5. **Lean, Test-Only Forgejo CI:**
   - `.forgejo/workflows/ci.yaml` runs `cargo test --locked` with `SQLX_OFFLINE=true` against a `postgres:18-alpine` service—skipping `cargo build --release` since CI only verifies tests.
   - `APP_DB__*` and `DATABASE_URL` are injected directly via `env:`, eliminating `.env` and `sed` hacks.
