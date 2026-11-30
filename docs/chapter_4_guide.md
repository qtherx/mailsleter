# Chapter 4: Telemetry & Observability — Axum Edition (2026 Industry Standard)

This document adapts **Chapter 4 (Telemetry)** of *Zero to Production in Rust* to the modern **Axum + Tower + Tracing** ecosystem.

Chapter 4 is one of the most critical chapters in the book. It transitions our application from naive `println!` and basic unstructured logging to production-grade **distributed tracing, structured logging, request correlation IDs, and secret redaction**.

---

## 1. High-Level Concept Translation: `actix-web` vs `axum`

| Concept | `actix-web` (In the Book) | `axum` (Our Modern Stack) | Why `axum` / Tower in 2026? |
| :--- | :--- | :--- | :--- |
| **HTTP Request Logging Middleware** | `actix_web::middleware::Logger` | `tower_http::trace::TraceLayer` | Built on Tower, the universal middleware standard for Tokio, Hyper, and Axum. Highly composable and customizable. |
| **Request ID / Correlation ID** | `tracing_actix_web::TracingLogger` (external crate) | `tower_http::request_id::{SetRequestIdLayer, MakeRequestUuid}` + `PropagateRequestIdLayer` | Request ID generation, header injection (`x-request-id`), and propagation are standard modular Tower layers. |
| **Trace Spans on Requests** | Automatic via `tracing-actix-web` | Custom `make_span_with` on `TraceLayer::new_for_http()` | Injects request path, method, status code, and `request_id` into every span created by Tower. |
| **Handler Instrumentation** | `#[tracing::instrument(...)]` | `#[tracing::instrument(...)]` | **Identical!** The `tracing` crate is framework-agnostic. |
| **Tracing Subscriber Setup** | `tracing-subscriber`, `tracing-bunyan-formatter`, `tracing-log` | `tracing-subscriber` (EnvFilter + Json / Bunyan / Pretty layers), `tracing-log` | In modern Rust, `tracing-subscriber` with `tracing_subscriber::fmt::layer().json()` or bunyan is standard across all backends. |
| **Test Logging Initialisation** | `lazy_static` + `init_subscriber` | `std::sync::LazyLock` (built into Rust std since 1.80!) or `once_cell` | No external `lazy_static` needed anymore in modern Rust! |
| **Sensitive Data Protection** | `secrecy` crate (`Secret<String>`) | `secrecy` crate (`Secret<String>`) | **Identical!** Still the industry standard for preventing secrets (DB passwords) from leaking into logs. |

---

## 2. Chapter 4 Architecture & Flow

```mermaid
flowchart TD
    Req["Incoming HTTP Request<br>(POST /subscriptions)"] --> IdLayer["SetRequestIdLayer<br>(Assigns UUID v4 x-request-id)"]
    IdLayer --> TraceLayer["TraceLayer<br>(Opens tracing Span with request_id, method, uri)"]
    TraceLayer --> Handler["#[tracing::instrument]<br>subscribe handler"]
    Handler --> DB["#[tracing::instrument]<br>insert_subscriber (sqlx query)"]
    DB --> Formatter["tracing-subscriber (Layered pipeline)"]
    Formatter --> Sink["STDOUT (JSON / Bunyan / Pretty Log)"]
```

---

## 3. Step-by-Step Implementation & Axum Translation

### Step 1: Telemetry Initialization Module (`src/telemetry.rs`)

We build a reusable subscriber pipeline supporting composable formatting (JSON for production, pretty terminal for local dev, or silent sink for tests).

```rust
// src/telemetry.rs
use tracing::{subscriber::set_global_default, Subscriber};
use tracing_bunyan_formatter::{BunyanFormattingLayer, JsonStorageLayer};
use tracing_log::LogTracer;
use tracing_subscriber::{layer::SubscriberExt, EnvFilter, Registry};
use tracing_subscriber::fmt::MakeWriter;

/// Compose multiple layers into a `tracing` subscriber.
pub fn get_subscriber<Sink>(
    name: String,
    env_filter: String,
    sink: Sink,
) -> impl Subscriber + Send + Sync
where
    Sink: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(env_filter));
    let formatting_layer = BunyanFormattingLayer::new(name, sink);

    Registry::default()
        .with(env_filter)
        .with(JsonStorageLayer)
        .with(formatting_layer)
}

/// Register a subscriber as the global default to process span data.
pub fn init_subscriber(subscriber: impl Subscriber + Send + Sync) {
    LogTracer::init().expect("Failed to set logger");
    set_global_default(subscriber).expect("Failed to set subscriber");
}
```

---

### Step 2: Request ID & Tracing Middleware in Axum (`src/startup.rs` or `src/lib.rs`)

In Chapter 4, the book uses `tracing-actix-web` to attach a root span with a `request_id` to every incoming HTTP request.

In **Axum**, we achieve this natively with `tower-http`:

```rust
use axum::{
    routing::{get, post},
    Router,
    http::{Request, HeaderName},
};
use tower_http::{
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    trace::{TraceLayer, DefaultOnResponse},
};
use tower::ServiceBuilder;
use tracing::Level;
use sqlx::PgPool;

static REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

pub fn app(pool: PgPool) -> Router {
    let middleware_stack = ServiceBuilder::new()
        // 1. Generate a UUIDv4 and set 'x-request-id' on the request
        .layer(SetRequestIdLayer::new(
            REQUEST_ID_HEADER.clone(),
            MakeRequestUuid,
        ))
        // 2. Open a tracing span for every request, logging its request_id
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(|request: &Request<_>| {
                    let request_id = request
                        .headers()
                        .get(&REQUEST_ID_HEADER)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("unknown");

                    tracing::info_span!(
                        "request",
                        %request_id,
                        method = %request.method(),
                        uri = %request.uri(),
                    )
                })
                .on_response(DefaultOnResponse::new().level(Level::INFO)),
        )
        // 3. Propagate 'x-request-id' into the outgoing HTTP response headers
        .layer(PropagateRequestIdLayer::new(REQUEST_ID_HEADER.clone()));

    Router::new()
        .route("/health_check", get(crate::routes::health_check))
        .route("/subscriptions", post(crate::routes::subscribe))
        .layer(middleware_stack)
        .with_state(pool)
}
```

---

### Step 3: Instrumenting Route Handlers & Sub-Operations

The book teaches us to separate handler concerns into sub-routines and instrument each with `#[tracing::instrument]`. This automatically tracks entry, exit, duration, and arguments in nested spans.

```rust
// src/routes/subscriptions.rs
use axum::{
    extract::{State, Form},
    http::StatusCode,
    response::IntoResponse,
};
use sqlx::PgPool;
use uuid::Uuid;
use chrono::Utc;

#[derive(serde::Deserialize)]
pub struct FormData {
    pub email: String,
    pub name: String,
}

#[tracing::instrument(
    name = "Adding a new subscriber",
    skip(form, pool),
    fields(
        subscriber_email = %form.email,
        subscriber_name = %form.name
    )
)]
pub async fn subscribe(
    State(pool): State<PgPool>,
    Form(form): Form<FormData>,
) -> impl IntoResponse {
    match insert_subscriber(&pool, &form).await {
        Ok(_) => StatusCode::OK,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

#[tracing::instrument(
    name = "Saving new subscriber details in the database",
    skip(form, pool)
)]
pub async fn insert_subscriber(
    pool: &PgPool,
    form: &FormData,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        INSERT INTO subscriptions (id, email, name, subscribed_at)
        VALUES ($1, $2, $3, $4)
        "#,
        Uuid::new_v4(),
        form.email,
        form.name,
        Utc::now()
    )
    .execute(pool)
    .await
    .map_err(|e| {
        tracing::error!("Failed to execute query: {:?}", e);
        e
    })?;

    Ok(())
}
```

---

### Step 4: Test Logging Setup (Modern Rust 2026 Edition)

In the book, `lazy_static` was required to ensure the global logger/subscriber was initialized exactly once across parallel integration test executions.

In **modern Rust**, we use standard library **`std::sync::LazyLock`** without any external dependencies:

```rust
// tests/health_check.rs
use std::sync::LazyLock;
use mailsleter::telemetry::{get_subscriber, init_subscriber};

// Ensures the subscriber is only initialized once for all tests
static TRACING: LazyLock<()> = LazyLock::new(|| {
    let default_filter_level = "info".to_string();
    let subscriber_name = "test".to_string();

    if std::env::var("TEST_LOG").is_ok() {
        let subscriber = get_subscriber(subscriber_name, default_filter_level, std::io::stdout);
        init_subscriber(subscriber);
    } else {
        let subscriber = get_subscriber(subscriber_name, default_filter_level, std::io::sink);
        init_subscriber(subscriber);
    };
});

async fn spawn_app() -> TestApp {
    LazyLock::force(&TRACING);
    // ... rest of test harness
}
```
> Running `cargo test` runs tests quietly. Running `TEST_LOG=true cargo test health_check` dumps rich structured JSON/Bunyan traces for debugging!

---

### Step 5: Redacting Sensitive Data with `secrecy`

To prevent database passwords and API tokens from leaking into trace logs:
```rust
use secrecy::{Secret, ExposeSecret};

#[derive(serde::Deserialize)]
pub struct DatabaseSettings {
    pub username: String,
    pub password: Secret<String>, // Wrapping in Secret<String>
    pub port: u16,
    pub host: String,
    pub database_name: String,
}

impl DatabaseSettings {
    pub fn connection_string(&self) -> Secret<String> {
        Secret::new(format!(
            "postgres://{}:{}@{}:{}/{}",
            self.username,
            self.password.expose_secret(),
            self.host,
            self.port,
            self.database_name
        ))
    }
}
```
*(Printing `format!("{:?}", db_settings)` now prints `password: [REDACTED]`).*

---

## 4. Required Dependencies for Chapter 4 (Axum Stack)

```toml
[dependencies]
axum = "0.8"
tokio = { version = "1", features = ["full"] }
tower = { version = "0.5", features = ["util"] }
tower-http = { version = "0.6", features = ["trace", "request-id", "util"] }
tracing = { version = "0.1", features = ["log"] }
tracing-subscriber = { version = "0.3", features = ["registry", "env-filter"] }
tracing-bunyan-formatter = "0.3"
tracing-log = "0.2"
secrecy = { version = "0.10", features = ["serde"] }
serde = { version = "1.0", features = ["derive"] }
uuid = { version = "1", features = ["v4", "serde"] }
chrono = { version = "0.4", features = ["serde"] }
sqlx = { version = "0.8", features = ["runtime-tokio", "tls-rustls", "postgres", "uuid", "chrono", "migrate"] }
```
