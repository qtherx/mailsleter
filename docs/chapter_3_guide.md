# Chapter 3: Sign Up A New Subscriber — Axum Edition (2026 Industry Standard)

This document adapts **Chapter 3** of *Zero to Production in Rust* from `actix-web` to **`axum`** (with Tokio and `sqlx`). It preserves every architectural principle and testing pattern taught in the book while using modern idiomatic Rust.

---

## 1. High-Level Concept Translation: `actix-web` vs `axum`

| Concept | `actix-web` (In the Book) | `axum` (Our Modern Stack) | Why `axum` in 2026? |
| :--- | :--- | :--- | :--- |
| **Ecosystem & Runtime** | Custom actor-based heritage, dedicated multi-threaded worker model | Native citizen of the **`tokio`** + **`tower`** + **`hyper`** ecosystem | Maintained directly by the Tokio organization. First-class middleware reuse across any Tower/Hyper service. |
| **Server & App Instantiation** | `HttpServer::new(\|\| App::new().route(...))` (App factory closure per thread) | `let app = Router::new().route(...); axum::serve(listener, app)` | Axum uses standard Tokio tasks under the hood. No factory closures needed unless instantiating non-`Clone` state. |
| **Routing** | `.route("/health_check", web::get().to(health_check))` | `.route("/health_check", get(health_check))` | Clean, concise routing DSL built on Tower services. |
| **Response Types** | Returns `impl Responder` (e.g. `HttpResponse::Ok().finish()`) | Returns `impl IntoResponse` (e.g. `StatusCode::OK` or `()`) | Anything implementing `IntoResponse` can be returned (tuples, status codes, JSON, headers). |
| **Shared State / Dependency Injection** | `App::new().app_data(web::Data::new(pool))` & handler: `pool: web::Data<PgPool>` | `Router::new().with_state(pool)` & handler: `State(pool): State<PgPool>` | Type-safe, compile-time verified application state via `axum::extract::State`. No runtime lookup panics. |
| **Form Data Extraction** | Handler: `form: web::Form<FormData>` | Handler: `Form(form): Form<FormData>` | Both use `serde::Deserialize` under the hood for `application/x-www-form-urlencoded`. |
| **Integration Test Execution** | `actix_web::rt::spawn` running `server` | `tokio::spawn(async move { axum::serve(listener, app).await })` | Standard Tokio asynchronous task. |

---

## 2. Chapter 3 Roadmap with Axum

```mermaid
flowchart TD
    A["Phase 1: Basic Health Check<br>(axum, tokio, StatusCode::OK)"] --> B["Phase 2: Black-box Integration Testing<br>(Spawn background axum::serve on port 0, reqwest)"]
    B --> C["Phase 3: Dual Crate Architecture<br>(Split into src/lib.rs + src/main.rs)"]
    C --> D["Phase 4: /subscriptions Endpoint<br>(axum::Form extractor, serde)"]
    D --> E["Phase 5: Persistence with sqlx<br>(PostgreSQL, axum::extract::State, sqlx::query!)"]
```

---

## 3. Phase-by-Phase Breakdown & Code Translation

### Phase 1: Our First Endpoint — Health Check (`GET /health_check`)

#### In the Book (`actix-web`):
```rust
use actix_web::{web, App, HttpResponse, HttpServer, Responder};

async fn health_check() -> impl Responder {
    HttpResponse::Ok().finish()
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    HttpServer::new(|| {
        App::new().route("/health_check", web::get().to(health_check))
    })
    .bind("127.0.0.1:8000")?
    .run()
    .await
}
```

#### Our Translation (`axum`):
```rust
use axum::{routing::get, http::StatusCode, response::IntoResponse, Router};

// Handler simply returns an HTTP 200 OK with an empty body
async fn health_check() -> impl IntoResponse {
    StatusCode::OK
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app = Router::new().route("/health_check", get(health_check));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await?;
    axum::serve(listener, app).await?;
    Ok(())
}
```

---

### Phase 2: Our First Integration Test (Black-Box Testing)

The testing philosophy is **identical** to the book:
1. We run the application as a real background task over TCP.
2. We bind to port `0` (`127.0.0.1:0`) so the OS dynamically assigns a random free port.
3. We query the endpoint via `reqwest` and assert status codes.

#### Test Harness (`tests/health_check.rs`):
```rust
use std::net::TcpListener;

// Spawns our application in the background and returns its bound address (e.g. "http://127.0.0.1:41235")
async fn spawn_app() -> String {
    // Bind to port 0 for random free port assignment by the OS
    let listener = TcpListener::bind("127.0.0.1:0").expect("Failed to bind random port");
    let port = listener.local_addr().unwrap().port();

    // Pass the standard listener to our library's run function
    let server = mailsleter::run(listener).expect("Failed to bind address");

    // Spawn the server on Tokio's background runtime
    tokio::spawn(server);

    format!("http://127.0.0.1:{}", port)
}

#[tokio::test]
async fn health_check_works() {
    // Arrange
    let address = spawn_app().await;
    let client = reqwest::Client::new();

    // Act
    let response = client
        .get(&format!("{}/health_check", &address))
        .send()
        .await
        .expect("Failed to execute request.");

    // Assert
    assert!(response.status().is_success());
    assert_eq!(Some(0), response.content_length());
}
```

---

### Phase 3: Project Refactoring (`src/lib.rs`, `src/main.rs`, and `Cargo.toml`)

Because integration tests in `tests/*.rs` are compiled as **separate external crates**, they **cannot** import code from a binary-only crate (`src/main.rs`). If `src/lib.rs` does not exist, `cargo test` will fail with an error saying `mailsleter` is not a dependency.

**Fix:** Do **not** add `mailsleter` to `[dependencies]`. Instead, create `src/lib.rs` so Cargo exposes a library target alongside your binary target:

```toml
# Cargo.toml (optional to write explicitly — Cargo infers these if src/lib.rs & src/main.rs exist)
[lib]
path = "src/lib.rs"

[[bin]]
path = "src/main.rs"
name = "mailsleter"
```

And add the dependencies needed across Chapter 3:

```toml
[dependencies]
axum = "0.8"
tokio = { version = "1", features = ["full"] }
serde = { version = "1.0", features = ["derive"] } # Needed in Phase 4
sqlx = { version = "0.8", features = ["runtime-tokio", "tls-rustls", "postgres", "uuid", "chrono", "migrate"] } # Phase 5
uuid = { version = "1", features = ["v4"] } # Phase 5
chrono = { version = "0.4" } # Phase 5

[dev-dependencies]
reqwest = "0.12" # Needed in Phase 2 for integration tests
```

#### `src/lib.rs`:
```rust
use axum::{routing::get, http::StatusCode, response::IntoResponse, Router};
use std::net::TcpListener;
use std::future::Future;

pub async fn health_check() -> impl IntoResponse {
    StatusCode::OK
}

// Builds the Axum router
pub fn app() -> Router {
    Router::new().route("/health_check", get(health_check))
}

// Takes a standard TcpListener and returns a future running the Axum server
pub fn run(listener: TcpListener) -> Result<impl Future<Output = Result<(), std::io::Error>>, std::io::Error> {
    listener.set_nonblocking(true)?;
    let tokio_listener = tokio::net::TcpListener::from_std(listener)?;
    let router = app();

    Ok(async move {
        axum::serve(tokio_listener, router).await
    })
}
```

#### `src/main.rs`:
```rust
use std::net::TcpListener;
use mailsleter::run;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:8000")?;
    println!("Server running on http://127.0.0.1:8000");
    run(listener)?.await?;
    Ok(())
}
```

---

### Phase 4: Subscriptions Endpoint (`POST /subscriptions`)

Handling incoming HTML form submissions (`application/x-www-form-urlencoded`):

#### In the Book (`actix-web`):
```rust
#[derive(serde::Deserialize)]
struct FormData {
    email: String,
    name: String,
}

async fn subscribe(_form: web::Form<FormData>) -> HttpResponse {
    HttpResponse::Ok().finish()
}
```

#### In Our App (`axum`):
```rust
use axum::{extract::Form, http::StatusCode, response::IntoResponse};

#[derive(serde::Deserialize)]
pub struct FormData {
    pub email: String,
    pub name: String,
}

pub async fn subscribe(Form(form): Form<FormData>) -> impl IntoResponse {
    // Form is automatically deserialized; if missing or invalid, Axum returns 422/400
    StatusCode::OK
}
```

---

### Phase 5: Persistence with PostgreSQL & `sqlx`

Injecting the `PgPool` into handlers:

#### In the Book (`actix-web`):
```rust
// Registration:
App::new().app_data(web::Data::new(connection_pool.clone()))

// In Handler:
async fn subscribe(
    form: web::Form<FormData>,
    pool: web::Data<PgPool>,
) -> HttpResponse { ... }
```

#### In Our App (`axum`):
```rust
use axum::{
    extract::{State, Form},
    http::StatusCode,
    response::IntoResponse,
};
use sqlx::PgPool;

// Router with State:
pub fn app(pool: PgPool) -> Router {
    Router::new()
        .route("/health_check", get(health_check))
        .route("/subscriptions", post(subscribe))
        .with_state(pool)
}

// In Handler:
pub async fn subscribe(
    State(pool): State<PgPool>,
    Form(form): Form<FormData>,
) -> impl IntoResponse {
    let result = sqlx::query!(
        r#"
        INSERT INTO subscriptions (id, email, name, subscribed_at)
        VALUES ($1, $2, $3, $4)
        "#,
        uuid::Uuid::new_v4(),
        form.email,
        form.name,
        chrono::Utc::now()
    )
    .execute(&pool)
    .await;

    match result {
        Ok(_) => StatusCode::OK,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}
```

---

## 4. Key Differences Summary for Your Day-to-Day Work

1. **State is strongly typed at compile time in Axum**: If you write `State(pool): State<PgPool>` in a handler, your `Router` **must** provide `with_state(pool)` of matching type, otherwise it will not even compile. In Actix, missing `app_data` only resulted in a runtime 500 error panic.
2. **Standard Tokio Primitives**: Since Axum runs directly on `tokio::net::TcpListener` and Hyper, all standard Tokio utilities, graceful shutdown (`with_graceful_shutdown`), and Tower middleware (`tower_http::trace::TraceLayer`) integrate seamlessly.
3. **Smooth Path to SeaORM / SQLx**: Both `sqlx::PgPool` and `sea_orm::DatabaseConnection` are cheaply cloneable and fit identically inside Axum's `with_state(...)`.

---

## Next Steps
Now that the architecture is tailored to `axum`, we can proceed with implementation:
1. Update [Cargo.toml](file:///home/samandar/Projects/p/mailsleter/Cargo.toml) with `axum`, `tokio`, `serde`, and `reqwest` (dev-dependency).
2. Write [src/lib.rs](file:///home/samandar/Projects/p/mailsleter/src/lib.rs) and [src/main.rs](file:///home/samandar/Projects/p/mailsleter/src/main.rs).
3. Create our first black-box integration test in [tests/health_check.rs](file:///home/samandar/Projects/p/mailsleter/tests/health_check.rs) and run `cargo test`.
