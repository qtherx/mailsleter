# Mailsleter

An email newsletter service API built with Rust, Axum, SQLx, PostgreSQL, and Redis—adapted from _Zero To Production In Rust_ to a modern 2026 Axum + Tower stack.

## Tech Stack

- **Web Framework:** [Axum](https://github.com/tokio-rs/axum) + [Tower](https://github.com/tower-rs/tower) / `tower-http`
- **Async Runtime:** [Tokio](https://tokio.rs/)
- **Database:** PostgreSQL 18 + [SQLx](https://github.com/launchbadge/sqlx) (compile-time checked queries via `.sqlx/` offline cache)
- **Sessions & Auth:** `tower-sessions` + `tower-sessions-redis-store` (`fred`), Argon2id (`argon2`)
- **OpenAPI Docs:** `utoipa`, `utoipa-axum`, `utoipa-swagger-ui` (served at `/docs`)
- **Observability:** `tracing`, `tracing-bunyan-formatter`, `x-request-id`
- **Dev Environment:** Docker Compose (`compose.dev.yml` / `compose.prod.yml`), Nix Flakes (`flake.nix`)

## Running Locally

1. **Configure environment & app config:**

   ```bash
   cp .env.example .env
   cp config.example.toml config.toml
   ```

   _(For local `cargo run`, set `host = "localhost"` under `[db]` and `host = "127.0.0.1"` under `[redis]` in `config.toml`.)_

2. **Start Postgres & Redis:**

   ```bash
   docker compose -f compose.dev.yml up -d
   ```

3. **Run migrations & start the server:**

   ```bash
   sqlx migrate run
   cargo run -- -C config.toml
   ```

   Swagger UI is available at `http://127.0.0.1:8080/docs`.

4. **Run tests:**
   ```bash
   cargo test
   ```

---

## How It Works & Architectural Decisions

### Why the Newtype Pattern?

Types like `SubscriberEmail`, `SubscriberName`, `IdempotencyKey`, and `UserId(Uuid)` enforce domain invariants **once at the boundary** (_"Parse, don't validate"_). Once constructed, downstream functions and database queries can rely on their validity at compile time without repeating validation checks.

### Why a Single Crate (Not a Multi-Crate Workspace)?

Splitting a small-to-medium web service into `domain`, `infra`, and `api` crates often creates artificial boundaries and cyclic/inter-dependent crate friction without real compile-time or reuse benefits. A single crate with clear modules (`domain/`, `auth/`, `idempotency/`, `routes/`, `startup.rs`) keeps boundaries clean and refactoring effortless.

### Why DTOs & Errors Live in `routes/` (Instead of `schemas/` & `errors/`)

- **No circular-import problem:** Unlike Python/FastAPI, Rust's module system doesn't need a separate `schemas/` folder to break circular imports.
- **Co-location:** Request structs (`LoginFormData`, `ChangePasswordFormData`, `AdminNewsletterFormData`) and endpoint-specific HTTP errors (`LoginError`, `AdminError`, `SubscribeError`) are each tied to a single route's HTTP contract. Keeping them next to their handler avoids jumping across folders for zero reuse.

### The Role of Tokio

Tokio provides the async runtime that drives:

- The Axum HTTP server (`axum::serve`)
- Non-blocking Postgres (`sqlx`) and Redis (`fred`) I/O
- Background tasks (`tokio::spawn(run_worker_until_stopped(...))` for the newsletter delivery queue)
- Offloading CPU-bound Argon2id password hashing/verification via `tokio::task::spawn_blocking`

### The Role of Tower

Tower provides composable middleware (`ServiceBuilder` / `Layer`) around Axum:

- `SetRequestIdLayer` & `PropagateRequestIdLayer` (`x-request-id`)
- `TraceLayer` for structured request/response logging
- `SessionManagerLayer` (`tower-sessions`) for Redis-backed HTTP-only session cookies
- Route-scoped auth middleware (`axum::middleware::from_fn(reject_anonymous_users)`) protecting `/admin/*`

### The Role of SQLx

SQLx is a typed SQL toolkit—not an ORM:

- Queries are written in plain SQL and checked against the database schema at compile time (`sqlx::query!` / `sqlx::query_as!` with `.sqlx/` offline metadata).
- Transactions (`Transaction<'_, Postgres>`) power atomic operations like the **Transactional Outbox** (`newsletter_issues` + `issue_delivery_queue` + `idempotency`) and `FOR UPDATE SKIP LOCKED` in the background worker.

## Conclusion

`mailsleter` demonstrates an idiomatic, pragmatic Rust backend architecture: type-driven domain modeling, flat feature-grouped routes, compile-time checked SQL, composable Tower middleware, and isolated per-test databases.
