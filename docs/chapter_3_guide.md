# Chapter 3: Sign Up A New Subscriber (Axum Edition)

We build our first two endpoints (`GET /health_check` and `POST /subscriptions`), write black-box integration tests, and connect PostgreSQL with `sqlx`.

---

## 3.1–3.2 Strategy & Web Framework
* **Strategy:** Start with the smallest testable slice—a health check—then add form parsing and database persistence.
* **Framework:** The book uses `actix-web`. We use **`axum`** (built on `tokio`, `tower`, and `hyper`).
  * `actix-web` uses `HttpServer::new(|| App::new())` (factory closure per worker thread).
  * `axum` uses `Router::new()` + `axum::serve(listener, app)` directly on Tokio tasks.

---

## 3.3 First Endpoint: `GET /health_check`

**Why:** Verify the server boots, accepts TCP connections, and routes requests before adding any business logic.

**1. Update `Cargo.toml`:**
```toml
[dependencies]
axum = "0.8"
tokio = { version = "1", features = ["full"] }
```

**2. Write `src/main.rs`:**
```rust
use axum::{http::StatusCode, response::IntoResponse, routing::get, Router};

async fn health_check() -> impl IntoResponse {
    StatusCode::OK
}

#[tokio::main]
async fn main() -> Result<(), std::io::Error> {
    let app = Router::new().route("/health_check", get(health_check));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await?;
    axum::serve(listener, app).await
}
```
* **Why `#[tokio::main]`:** Rust has no built-in async runtime; this macro boots Tokio's multi-threaded executor.
* **Why `impl IntoResponse`:** Axum's equivalent of `actix_web::Responder`. `StatusCode::OK` returns `200 OK` with an empty body.

---

## 3.4–3.5 First Integration Test (Black-Box Testing)

**Why black-box tests?** Calling `health_check().await` directly skips routing, extractors, and HTTP serialization. Instead, we spin up the real server on a background task and hit it with `reqwest`.

**Why split `src/lib.rs` and `src/main.rs`?**
Integration tests in `tests/*.rs` are compiled as **separate external crates**. They cannot import from a binary-only crate (`src/main.rs`). Creating `src/lib.rs` exposes `mailsleter` as a library target—**do not** add `mailsleter` to `[dependencies]`.

**1. Update `Cargo.toml`:**
```toml
[dev-dependencies]
reqwest = "0.12"
```

**2. Move server logic to `src/lib.rs`:**
```rust
use axum::{http::StatusCode, response::IntoResponse, routing::get, Router};
use std::future::Future;
use std::net::TcpListener;

async fn health_check() -> impl IntoResponse {
    StatusCode::OK
}

pub fn run(
    listener: TcpListener,
) -> Result<impl Future<Output = Result<(), std::io::Error>>, std::io::Error> {
    listener.set_nonblocking(true)?;
    let tokio_listener = tokio::net::TcpListener::from_std(listener)?;
    let app = Router::new().route("/health_check", get(health_check));

    Ok(async move { axum::serve(tokio_listener, app).await })
}
```
* **Why `std::net::TcpListener`?** Binding to `127.0.0.1:0` lets the OS pick a random free port, preventing port collisions when tests run in parallel. We read the assigned port via `listener.local_addr().unwrap().port()` before handing the listener to Tokio.

**3. Keep `src/main.rs` thin:**
```rust
use mailsleter::run;
use std::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:8000")?;
    run(listener)?.await
}
```

**4. Create `tests/health_check.rs`:**
```rust
use std::net::TcpListener;

fn spawn_app() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("Failed to bind random port");
    let port = listener.local_addr().unwrap().port();
    let server = mailsleter::run(listener).expect("Failed to bind address");
    tokio::spawn(server);
    format!("http://127.0.0.1:{}", port)
}

#[tokio::test]
async fn health_check_works() {
    let address = spawn_app();
    let client = reqwest::Client::new();

    let response = client
        .get(&format!("{}/health_check", &address))
        .send()
        .await
        .expect("Failed to execute request.");

    assert!(response.status().is_success());
    assert_eq!(Some(0), response.content_length());
}
```
* **Why `tokio::spawn`?** Runs the server concurrently in the background. When `#[tokio::test]` exits, the Tokio runtime drops and cleans up the server automatically.

---

## 3.7 Working With HTML Forms (`POST /subscriptions`)

**Requirements:**
* `POST /subscriptions` accepts `application/x-www-form-urlencoded` (`name=...&email=...`).
* Valid payload -> `200 OK`.
* Missing `name` or `email` -> `400 Bad Request` (or `422` in Axum's default `Form` extractor).

**1. Update `Cargo.toml`:**
```toml
[dependencies]
serde = { version = "1.0", features = ["derive"] }
```

**2. Add `FormData` and `subscribe` in `src/lib.rs`:**
```rust
use axum::{extract::Form, routing::post};

#[derive(serde::Deserialize)]
pub struct FormData {
    pub email: String,
    pub name: String,
}

async fn subscribe(Form(_form): Form<FormData>) -> impl IntoResponse {
    StatusCode::OK
}
```
* **Why `Form<FormData>`?** Axum's extractor deserializes the URL-encoded body using `serde` *before* the handler runs. If fields are missing, Axum short-circuits with an error response automatically.
* **Register route:** `.route("/subscriptions", post(subscribe))`

**3. Add tests in `tests/health_check.rs`:**
* `subscribe_returns_a_200_for_valid_form_data`
* `subscribe_returns_a_400_when_data_is_missing` (table-driven test for missing `name`, missing `email`, and empty body).

---

## 3.8 Storing Data: PostgreSQL & `sqlx`

**Why `sqlx`?**
* Async-native (built for Tokio, no blocking thread pools).
* Pure Rust driver (no `libpq` C dependency).
* **Compile-time checked queries:** `sqlx::query!` verifies SQL syntax and column types against a live DB at compile time.

**1. Update `Cargo.toml`:**
```toml
[dependencies]
sqlx = { version = "0.8", features = ["runtime-tokio", "tls-rustls", "postgres", "uuid", "chrono", "migrate"] }
uuid = { version = "1", features = ["v4"] }
chrono = { version = "0.4" }
```

**2. Database & Migrations:**
* Run Postgres (e.g., via Docker) and create a migration:
  ```bash
  sqlx migrate add create_subscriptions_table
  ```
* In `migrations/<timestamp>_create_subscriptions_table.sql`:
  ```sql
  CREATE TABLE subscriptions(
     id uuid NOT NULL,
     PRIMARY KEY (id),
     email TEXT NOT NULL UNIQUE,
     name TEXT NOT NULL,
     subscribed_at timestamptz NOT NULL
  );
  ```
* Apply with `sqlx migrate run`.

**3. Inject `PgPool` via Axum `State`:**
* `actix-web` uses `app_data(web::Data::new(pool))` (runtime lookup).
* `axum` uses `.with_state(pool)` and `State(pool): State<PgPool>` (checked at compile time—missing state won't compile).

```rust
use axum::extract::State;
use chrono::Utc;
use sqlx::PgPool;
use uuid::Uuid;

async fn subscribe(
    State(pool): State<PgPool>,
    Form(form): Form<FormData>,
) -> impl IntoResponse {
    match sqlx::query!(
        r#"
        INSERT INTO subscriptions (id, email, name, subscribed_at)
        VALUES ($1, $2, $3, $4)
        "#,
        Uuid::new_v4(),
        form.email,
        form.name,
        Utc::now()
    )
    .execute(&pool)
    .await
    {
        Ok(_) => StatusCode::OK,
        Err(e) => {
            eprintln!("Failed to execute query: {}", e);
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}
```
* **Update `run`:** Pass `pool: PgPool` into `run(listener: TcpListener, pool: PgPool)` and attach `.with_state(pool)` to `Router`.

**4. Isolate Test Databases:**
* In `tests/health_check.rs`, `spawn_app()` should create a fresh, randomly named database per test, run migrations on it, and pass that `PgPool` to `mailsleter::run(listener, pool)`.
* **Why:** Parallel tests sharing one database will collide on `UNIQUE` email constraints.
