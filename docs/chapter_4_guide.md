# Chapter 4: Telemetry & Observability — Axum Edition (2026)

This guide follows the exact progression of **Chapter 4 (Telemetry)** in _Zero to Production in Rust_, adapted for **Axum + Tower + modern Rust (2024 edition)**.

Instead of dumping the final architecture all at once, we will build it up step by step—starting from basic `log` middleware, hitting the async correlation problem, migrating to `tracing`, and finally cleaning everything up with `#[tracing::instrument]`, `secrecy`, and `tower-http`.

---

## 4.1–4.2 Unknown Unknowns & Observability

When an application is running in production, you will encounter **unknown unknowns**—bugs and failure modes you didn't anticipate. Without telemetry (logs, metrics, traces), you are flying blind.

---

## 4.3 Logging

### 4.3.1 The `log` Crate

Rust's standard logging facade is the `log` crate, which provides five macros in order of severity: `trace!`, `debug!`, `info!`, `warn!`, and `error!`.

### 4.3.2 Axum's Logging Middleware (`TraceLayer`)

In the book, `actix_web::middleware::Logger` is used to log every incoming HTTP request. In **Axum**, middleware is built on **Tower**, and the equivalent is `tower_http::trace::TraceLayer`.

Add `tower-http` (with the `trace` feature) to `Cargo.toml`, then attach it to your `Router` in `src/startup.rs`:

```rust
// src/startup.rs
use tower_http::trace::TraceLayer;

pub fn app(pool: PgPool) -> Router {
    Router::new()
        .route("/health_check", get(health_check))
        .route("/subscriptions", post(subscribe))
        .layer(TraceLayer::new_for_http())
        .with_state(pool)
}
```

### 4.3.3 The Facade Pattern

`log` (and `TraceLayer` emitting `tracing`/`log` events) only _produces_ log records—it doesn't print them anywhere. You must register a global logger implementation in `src/main.rs`.

Initially, the book uses `env_logger`:

```rust
// src/main.rs
use env_logger::Env;

#[tokio::main]
async fn main() -> Result<(), std::io::Error> {
    env_logger::Builder::from_env(Env::default().default_filter_or("info")).init();
    // ... build & run Axum server
}
```

---

## 4.4 Instrumenting `POST /subscriptions`

### 4.4.1 Interactions With External Systems

Database queries are a prime place for things to go wrong. Let's add `log::info!` and `log::error!` around our `sqlx::query!` in `src/routes/subscriptions.rs`:

```rust
// src/routes/subscriptions.rs
pub async fn subscribe(
    State(pool): State<PgPool>,
    Form(form): Form<FormData>,
) -> impl IntoResponse {
    log::info!(
        "Adding '{}' '{}' as a new subscriber.",
        form.email,
        form.name
    );
    log::info!("Saving new subscriber details in the database");

    match sqlx::query!(
        r#"INSERT INTO subscriptions (id, email, name, subscribed_at) VALUES ($1, $2, $3, $4)"#,
        Uuid::now_v7(),
        form.email,
        form.name,
        Utc::now()
    )
    .execute(&pool)
    .await
    {
        Ok(_) => {
            log::info!("New subscriber details have been saved");
            StatusCode::OK
        }
        Err(e) => {
            log::error!("Failed to execute query: {:?}", e);
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}
```

### 4.4.2–4.4.3 Think Like A User & Correlating Logs

When two users hit `POST /subscriptions` at the same time, their `log::info!` lines **interleave** in the terminal. You can't tell which `"Failed to execute query"` belongs to which user.

A quick fix is generating a `request_id` (`Uuid::now_v7()`) at the start of `subscribe` and printing it in every `log!` call:

```rust
let request_id = Uuid::now_v7();
log::info!("request_id {} - Adding '{}' '{}' as a new subscriber.", request_id, form.email, form.name);
```

This works, but it's tedious, error-prone, and doesn't capture **how long** each step took. We need **structured logging**.

---

## 4.5 Structured Logging

### 4.5.1–4.5.2 The `tracing` Crate & Migrating From `log`

`tracing` extends traditional logging with **Spans**: a named period of time with a start, an end, and structured key-value fields.

First, replace `log::info!` / `log::error!` with `tracing::info!` / `tracing::error!`.

### 4.5.3 `tracing`'s `Span`

Instead of repeating `request_id` in every log message, we create a `request_span`:

```rust
let request_id = Uuid::now_v7();
let request_span = tracing::info_span!(
    "Adding a new subscriber.",
    %request_id,
    subscriber_email = %form.email,
    subscriber_name = %form.name
);
let _request_span_guard = request_span.enter();
```

### 4.5.4 Instrumenting Futures (The Async Trap!)

> [!WARNING]
> **Never hold a `Span` guard (`span.enter()`) across an `.await` point!**
> In async Rust, a task can yield at `.await` and another task can run on the same thread, causing spans to get mixed up.

Instead, use `.instrument(span)` from `tracing::Instrument` on the future itself:

```rust
use tracing::Instrument;

let query_span = tracing::info_span!("Saving new subscriber details in the database");

match sqlx::query!(/* ... */)
    .execute(&pool)
    .instrument(query_span)
    .await
{
    // ...
}
```

### 4.5.5–4.5.8 `Subscriber`, `tracing-subscriber`, `tracing-bunyan-formatter`, and `tracing-log`

Just like `log` needs `env_logger`, `tracing` needs a **`Subscriber`** to process spans and events.

We compose one using `tracing-subscriber`:

- `EnvFilter`: reads `RUST_LOG` (defaulting to `"info"`).
- `JsonStorageLayer` + `BunyanFormattingLayer` (from `tracing-bunyan-formatter`): outputs structured JSON logs (or in 2026, `tracing_subscriber::fmt::layer().json()` is also widely used).
- `LogTracer::init()` (from `tracing-log`): bridges any crate still using `log` (like `sqlx`) into `tracing`.

### 4.5.9–4.5.10 Removing `env_logger` & Cleaning Up Initialisation (`src/telemetry.rs`)

Remove `env_logger` and `log` from `Cargo.toml`, and extract the subscriber setup into `src/telemetry.rs`:

```rust
// src/telemetry.rs
use tracing::{subscriber::set_global_default, Subscriber};
use tracing_bunyan_formatter::{BunyanFormattingLayer, JsonStorageLayer};
use tracing_log::LogTracer;
use tracing_subscriber::{fmt::MakeWriter, layer::SubscriberExt, EnvFilter, Registry};

pub fn get_subscriber<Sink>(
    name: String,
    env_filter: String,
    sink: Sink,
) -> impl Subscriber + Send + Sync
where
    Sink: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(env_filter));
    let formatting_layer = BunyanFormattingLayer::new(name, sink);

    Registry::default()
        .with(env_filter)
        .with(JsonStorageLayer)
        .with(formatting_layer)
}

pub fn init_subscriber(subscriber: impl Subscriber + Send + Sync) {
    LogTracer::init().expect("Failed to set logger");
    set_global_default(subscriber).expect("Failed to set subscriber");
}
```

Now `src/main.rs` is just two lines:

```rust
let subscriber = get_subscriber("mailsleter".into(), "info".into(), std::io::stdout);
init_subscriber(subscriber);
```

### 4.5.11 Logs For Integration Tests (`std::sync::LazyLock`)

In the book, `lazy_static` is used to initialize the subscriber once across all integration tests. In **modern Rust (1.80+ / 2024 edition)**, `std::sync::LazyLock` is built into the standard library:

```rust
// tests/health_check.rs
use std::sync::LazyLock;
use mailsleter::telemetry::{get_subscriber, init_subscriber};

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
    // ...
}
```

Run `cargo test` for quiet tests, or `TEST_LOG=true cargo test` to see full JSON traces.

### 4.5.12 Cleaning Up Instrumentation Code — `#[tracing::instrument]`

All that manual `info_span!` + `.instrument()` boilerplate can be replaced with the `#[tracing::instrument]` proc-macro!

Extract the DB call into `insert_subscriber` and annotate both functions:

```rust
// src/routes/subscriptions.rs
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
pub async fn insert_subscriber(pool: &PgPool, form: &FormData) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"INSERT INTO subscriptions (id, email, name, subscribed_at) VALUES ($1, $2, $3, $4)"#,
        Uuid::now_v7(),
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

### 4.5.13 Protect Your Secrets — `secrecy`

If you ever log `DatabaseSettings`, you don't want your database password leaking into logs. Wrap it in `secrecy::SecretString`:

```rust
use secrecy::{ExposeSecret, SecretString};

#[derive(serde::Deserialize)]
pub struct DatabaseSettings {
    pub username: String,
    pub password: SecretString,
    pub port: u16,
    pub host: String,
    pub database_name: String,
}

impl DatabaseSettings {
    pub fn connection_string(&self) -> SecretString {
        SecretString::from(format!(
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

### 4.5.14 Request Id (Axum + Tower Edition)

In the book, `tracing-actix-web` automatically attaches a `request_id` to a root span for every request.

In **Axum**, we compose this cleanly with `tower-http`'s `request_id` and `trace` layers in `src/startup.rs`:

```rust
// src/startup.rs
use axum::http::{HeaderName, Request};
use tower::ServiceBuilder;
use tower_http::{
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    trace::{DefaultOnResponse, TraceLayer},
};
use tracing::Level;

static REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

pub fn app(pool: PgPool) -> Router {
    let middleware_stack = ServiceBuilder::new()
        .layer(SetRequestIdLayer::new(REQUEST_ID_HEADER.clone(), MakeRequestUuid))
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
        .layer(PropagateRequestIdLayer::new(REQUEST_ID_HEADER.clone()));

    Router::new()
        .route("/health_check", get(health_check))
        .route("/subscriptions", post(subscribe))
        .layer(middleware_stack)
        .with_state(pool)
}
```

Now every request automatically gets an `x-request-id` header, a root `request` span, and all child spans (`subscribe`, `insert_subscriber`) inherit that `request_id`!

### 4.5.15 Leveraging The `tracing` Ecosystem

Because everything is built on `tracing`, you can later plug in `tracing-opentelemetry` to ship spans directly to Jaeger, Honeycomb, or Datadog without changing your handler code.

---

## 4.6 Required Dependencies (`Cargo.toml`)

```toml
tower = { version = "0.5", features = ["util"] }
tower-http = { version = "0.6", features = ["trace", "request-id", "util"] }
tracing = { version = "0.1", features = ["log"] }
tracing-subscriber = { version = "0.3", features = ["registry", "env-filter"] }
tracing-bunyan-formatter = "0.3"
tracing-log = "0.2"
secrecy = { version = "0.10", features = ["serde"] }
```
