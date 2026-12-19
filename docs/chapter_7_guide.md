# Chapter 7: Reject Invalid Subscribers #2 — Outbound HTTP, Wiremock & Axum

This guide follows the gradual progression of **Chapter 7** in _Zero to Production in Rust_, adapted to our current **Axum 0.8 + `utoipa-axum` + `sqlx 0.9` + `secrecy 0.10`** stack.

Instead of dumping the entire implementation at once, we will build it step by step:

1. Configure email client settings in [`src/configuration.rs`](../src/configuration.rs).
2. Build [`EmailClient`](../src/email_client.rs) incrementally and test it in isolation with `wiremock`.
3. Introduce `AppState` in [`src/startup.rs`](../src/startup.rs) and wire [`src/main.rs`](../src/main.rs) so `OpenApiRouter` shares `PgPool`, `EmailClient`, and `base_url`.
4. Refactor `tests/` into `tests/api/` with a reusable `TestApp` harness so all existing tests compile and pass with `AppState`.
5. Add the database migration for `status` and `subscription_tokens`.
6. Update `POST /subscriptions` to persist tokens and send confirmation emails.
7. Implement `GET /subscriptions/confirm` with `Query` and `#[utoipa::path]`, plus `tests/api/subscriptions_confirm.rs`.

---

## 7.1 High-Level Concepts & Our Stack

| Concept              | `actix-web` (In the Book)                  | Our Stack (`axum` 0.8 + `utoipa-axum`)                         | Why This Matters                                                                              |
| :------------------- | :----------------------------------------- | :------------------------------------------------------------- | :-------------------------------------------------------------------------------------------- |
| **Shared State**     | `App::new().app_data(web::Data::new(...))` | `AppState` struct passed to `OpenApiRouter::with_state(state)` | Compile-time checked, strongly typed state shared across all handlers.                        |
| **Secrets**          | `secrecy::Secret<String>` (`secrecy` 0.8)  | `secrecy::SecretString` (`secrecy` 0.10)                       | Our `Cargo.toml` uses `secrecy = "0.10"`, where `SecretString` is the standard type alias.    |
| **Query Parameters** | `web::Query<Parameters>`                   | `axum::extract::Query<Parameters>`                             | Deserializes `?subscription_token=...` directly into a typed struct.                          |
| **OpenAPI Docs**     | Manual or external                         | `#[utoipa::path(...)]` + `routes!(...)`                        | Every new endpoint (like `/subscriptions/confirm`) automatically appears in `/docs` (Scalar). |

---

## 7.2 Confirmation Flow

```mermaid
sequenceDiagram
    autonumber
    actor User as User / Browser
    participant Axum as Axum API (/subscriptions)
    participant DB as PostgreSQL
    participant Wiremock as Wiremock (Mock Email API)

    User->>Axum: POST /subscriptions (name & email)
    Axum->>DB: INSERT INTO subscriptions (status='pending_confirmation')
    Axum->>DB: INSERT INTO subscription_tokens (token, subscriber_id)
    Axum->>Wiremock: POST /email (Sends confirmation link with token)
    Axum-->>User: 200 OK

    Note over User,Wiremock: User receives email and clicks confirmation link
    User->>Axum: GET /subscriptions/confirm?subscription_token=XYZ
    Axum->>DB: Query subscriber_id from subscription_tokens
    Axum->>DB: UPDATE subscriptions SET status='confirmed'
    Axum-->>User: 200 OK (Confirmed!)
```

---

## 7.3 Step 1: Email Configuration (`src/configuration.rs`)

Before writing any HTTP client code, we need configuration for the email provider (base URL, sender address, authorization token, and timeout) plus `base_url` on `AppSettings` so we can build confirmation links.

Add `EmailClientSettings` to [`src/configuration.rs`](../src/configuration.rs):

```rust
// src/configuration.rs
#[derive(Deserialize)]
pub struct Settings {
    pub app: AppSettings,
    pub db: DBSettings,
    pub email_client: EmailClientSettings,
}

#[derive(Deserialize)]
pub struct AppSettings {
    pub host: String,
    pub port: u16,
    pub base_url: String,
}

#[derive(Deserialize)]
pub struct EmailClientSettings {
    pub base_url: String,
    pub api_key: secrecy::SecretString,
    pub sender_email: String,
    pub sandbox_domain: String,
    pub timeout_milliseconds: u64,
}

impl EmailClientSettings {
    pub fn sender(&self) -> Result<crate::domain::SubscriberEmail, String> {
        crate::domain::SubscriberEmail::parse(self.sender_email.clone())
    }

    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.timeout_milliseconds)
    }
}
```

**Why start here?** Keeping configuration strongly typed lets `config` deserialize `config.toml` / `APP__EMAIL_CLIENT__*` environment variables automatically. Make sure `config.toml` includes `base_url` under `[app]` and `timeout_milliseconds` under `[email_client]`:

```toml
# config.toml
[app]
host = "127.0.0.1"
port = 8080
base_url = "http://127.0.0.1:8080"

[email_client]
base_url = "https://api.mailgun.net"
api_key = "your-mailgun-api-key"
sender_email = "your-sender@example.com"
sandbox_domain = "your-sandbox-domain.mailgun.org"
timeout_milliseconds = 3000
```

---

## 7.4 Step 2: Building `EmailClient` Incrementally (`src/email_client.rs`)

### 2a. The Struct and Constructor

Start with a minimal struct wrapping `reqwest::Client`. Because `reqwest::Client` uses an `Arc` internally, deriving `Clone` on `EmailClient` is cheap.

```rust
// src/email_client.rs
use crate::domain::SubscriberEmail;
use reqwest::Client;
use secrecy::{ExposeSecret, SecretString};

#[derive(Clone)]
pub struct EmailClient {
    http_client: Client,
    base_url: String,
    sandbox_domain: String,
    sender: SubscriberEmail,
    api_key: SecretString,
}

impl EmailClient {
    pub fn new(
        base_url: String,
        sandbox_domain: String,
        sender: SubscriberEmail,
        api_key: SecretString,
        timeout: std::time::Duration,
    ) -> Self {
        let http_client = Client::builder()
            .timeout(timeout)
            .build()
            .expect("Failed to build HTTP client");

        Self {
            http_client,
            base_url,
            sandbox_domain,
            sender,
            api_key,
        }
    }
}
```

**Why `Arc` under the hood matters:** `reqwest::Client` manages a connection pool internally. Cloning `EmailClient` into every Axum handler or `AppState` reuses the same pool and TCP connections instead of opening new sockets per request.

### 2b. Adding `send_email`

Next, define the form payload expected by the email provider and implement `send_email`. We'll adapt the request format for **Mailgun**—a popular transactional email service:

```rust
// Mailgun expects form-encoded fields, not JSON.
// See: https://documentation.mailgun.com/en/latest/user_manual.html#sending-messages
#[derive(serde::Serialize)]
struct SendEmailRequest {
    from: String,
    to: String,
    subject: String,
    html: String,
    text: String,
}

impl EmailClient {
    pub async fn send_email(
        &self,
        recipient: &SubscriberEmail,
        subject: &str,
        html_content: &str,
        text_content: &str,
    ) -> Result<(), reqwest::Error> {
        let url = format!("{}/v3/{}/messages", self.base_url, self.sandbox_domain);
        let request_body = SendEmailRequest {
            from: self.sender.as_ref().to_string(),
            to: recipient.as_ref().to_string(),
            subject: subject.to_string(),
            html: html_content.to_string(),
            text: text_content.to_string(),
        };

        self.http_client
            .post(&url)
            .basic_auth("api", Some(self.api_key.expose_secret()))
            .form(&request_body)
            .send()
            .await?
            .error_for_status()?;

        Ok(())
    }
}
```

Notice `.error_for_status()?`: `reqwest` does not treat `4xx`/`5xx` responses as `Err` by default, so we explicitly convert non-2xx responses into errors.

**Key takeaway:** Mailgun's API requires Basic auth with username `api` and the API key as the password, and expects form-encoded fields (`from`, `to`, `subject`, `html`, `text`) posted to `{base_url}/v3/<sandbox_domain>/messages` (e.g. `https://api.mailgun.net/v3/<sandbox_domain>/messages` in production, or `mock_server.uri()` in tests).

---

## 7.5 Step 3: Testing `EmailClient` with `wiremock`

Instead of hitting a real email API in tests, we spin up a local `wiremock::MockServer` per test.

Start with a single happy-path test in `src/email_client.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use claims::assert_ok;
    use fake::Fake;
    use fake::faker::internet::en::SafeEmail;
    use fake::faker::lorem::en::{Paragraph, Sentence};
    use wiremock::matchers::{header, header_exists, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn email() -> SubscriberEmail {
        SubscriberEmail::parse(SafeEmail().fake()).unwrap()
    }

    fn email_client(base_url: String) -> EmailClient {
        EmailClient::new(
            base_url,
            "default".to_string(),
            email(),
            SecretString::from("test-api-key".to_string()),
            std::time::Duration::from_millis(200),
        )
    }

    #[tokio::test]
    async fn send_email_sends_the_expected_request() {
        let mock_server = MockServer::start().await;
        let client = email_client(mock_server.uri());

        Mock::given(header_exists("Authorization"))
            .and(header("Content-Type", "application/x-www-form-urlencoded"))
            .and(path("/v3/default/messages"))
            .and(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&mock_server)
            .await;

        let subject: String = Sentence(1..2).fake();
        let content: String = Paragraph(1..10).fake();

        let outcome = client.send_email(&email(), &subject, &content, &content).await;
        assert_ok!(outcome);
    }
}
```

Once that passes, add two more focused tests:

1. `send_email_fails_if_the_server_returns_500` — respond with `ResponseTemplate::new(500)` and `assert_err!(outcome)`.
2. `send_email_times_out_if_the_server_takes_too_long` — respond with `ResponseTemplate::new(200).set_delay(Duration::from_secs(180))` and `assert_err!(outcome)`.

**What this achieves:** We verify our HTTP client's headers, payload, error handling, and timeout behavior deterministically—no network calls, no flaky external APIs.

---

## 7.6 Step 4: Introducing `AppState` in `src/startup.rs`

Currently, [`src/startup.rs`](../src/startup.rs) passes `PgPool` directly to `.with_state(pool)`. To share `PgPool`, `EmailClient`, and `base_url`, we wrap them in `AppState`:

```rust
// src/startup.rs
#[derive(Clone)]
pub struct AppState {
    pub db_pool: PgPool,
    pub email_client: EmailClient,
    pub base_url: String,
}
```

Then update `app(...)` to accept `AppState`:

```rust
pub fn app(state: AppState) -> Router {
    // ... middleware_stack ...

    let (router, api) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(crate::routes::health))
        .routes(routes!(crate::routes::subscribe))
        .routes(routes!(crate::routes::confirm))
        .with_state(state)
        .split_for_parts();

    router
        .merge(SwaggerUi::new("/docs").url("/api-docs/openapi.json", api))
        .layer(middleware_stack)
}

pub fn run(
    listener: TcpListener,
    state: AppState,
) -> Result<axum::serve::Serve<tokio::net::TcpListener, Router, Router>, std::io::Error> {
    listener.set_nonblocking(true)?;
    let tokio_listener = tokio::net::TcpListener::from_std(listener)?;
    Ok(axum::serve(tokio_listener, app(state)))
}
```

Then wire `EmailClient` and `AppState` in [`src/main.rs`](../src/main.rs) from `get_configuration()`:

```rust
// src/main.rs
let config = get_configuration().expect("Failed to read configuration file");
let pool = sqlx::PgPool::connect(config.db.connection_string().expose_secret())
    .await
    .expect("Failed to connect to postgres");

let sender_email = config
    .email_client
    .sender()
    .expect("Invalid sender email address");
let timeout = config.email_client.timeout();
let email_client = EmailClient::new(
    config.email_client.base_url,
    config.email_client.sandbox_domain,
    sender_email,
    config.email_client.api_key,
    timeout,
);

let state = AppState {
    db_pool: pool,
    email_client,
    base_url: config.app.base_url,
};

let address = format!("{}:{}", config.app.host, config.app.port);
let listener = TcpListener::bind(address)?;
run(listener, state)?.await?;
```

Existing handlers that used `State(pool): State<PgPool>` will now use `State(state): State<AppState>` and access `state.db_pool`.

**Why `AppState`?** Unlike `actix-web` where each dependency is registered separately via `.app_data(...)`, Axum's `with_state` takes a single state type—bundling them in `AppState` keeps all shared dependencies compile-time checked.

---

## 7.7 Step 5: Refactoring `tests/` into `tests/api/` (`TestApp`)

Right now [`tests/health_check.rs`](../tests/health_check.rs) has its own `spawn_app` that passes `PgPool` to `run(...)`. Moving to `AppState` breaks it, so we refactor `tests/` into a shared `tests/api/` module now before adding new endpoints:

- `tests/api/main.rs`: declares `mod helpers; mod health_check; mod subscriptions;` (and later `mod subscriptions_confirm;`).
- `tests/common/mod.rs`: defines `TestApp` and `spawn_app()`, which:
  - Boots a fresh PostgreSQL database for each test.
  - Starts a `wiremock::MockServer` and passes its `uri()` as `email_client.base_url`.
  - Binds Axum to `127.0.0.1:0` and exposes `port`, `address`, `db_pool`, and `email_server`.
- `tests/api/health_check.rs` and `tests/api/subscriptions.rs`: reuse `crate::helpers::spawn_app()`.

```rust
// tests/common/mod.rs
pub struct TestApp {
    pub address: String,
    pub db_pool: PgPool,
    pub email_server: MockServer,
    pub port: u16,
}
```

**Key takeaway:** Every integration test gets its own isolated PostgreSQL database and its own `wiremock::MockServer`, so tests can run in parallel without interfering with each other.

---

## 7.8 Step 6: Database Migration for Confirmation

We need two schema changes:

1. A `status` column on `subscriptions` (`pending_confirmation` -> `confirmed`).
2. A `subscription_tokens` table mapping random tokens to `subscriber_id`.

Create a new migration with `sqlx migrate add create_subscription_tokens_table` (and/or add `status` to `subscriptions`):

```sql
-- Add status to subscriptions
ALTER TABLE subscriptions ADD COLUMN status TEXT NOT NULL DEFAULT 'confirmed';

-- Create subscription_tokens table
CREATE TABLE subscription_tokens(
   subscription_token TEXT NOT NULL,
   subscriber_id uuid NOT NULL
      REFERENCES subscriptions (id),
   PRIMARY KEY (subscription_token)
);
```

**Why `DEFAULT 'confirmed'`?** Existing rows in `subscriptions` already existed before double opt-in, so defaulting them to `'confirmed'` keeps migrations backwards-compatible while new signups explicitly insert `'pending_confirmation'`.

---

## 7.9 Step 7: Updating `subscribe` to Send Confirmation Emails

In [`src/routes/subscriptions.rs`](../src/routes/subscriptions.rs), `subscribe` now performs three steps:

1. Insert the subscriber with `status = 'pending_confirmation'`.
2. Generate a 25-character alphanumeric token (`rand`) and store it in `subscription_tokens`.
3. Send the confirmation email containing `{base_url}/subscriptions/confirm?subscription_token={token}`.

```rust
fn generate_subscription_token() -> String {
    let mut rng = rand::rng();
    std::iter::repeat_with(|| rng.sample(rand::distr::Alphanumeric))
        .map(char::from)
        .take(25)
        .collect()
}
```

Inside `subscribe`:

```rust
let subscription_token = generate_subscription_token();
store_token(&state.db_pool, subscriber_id, &subscription_token).await?;

send_confirmation_email(
    &state.email_client,
    new_subscriber,
    &state.base_url,
    &subscription_token,
)
.await?;
```

```rust
#[tracing::instrument(
    name = "Store subscription token in the database",
    skip(subscription_token, pool)
)]
async fn store_token(
    pool: &PgPool,
    subscriber_id: Uuid,
    subscription_token: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"INSERT INTO subscription_tokens (subscription_token, subscriber_id)
        VALUES ($1, $2)"#,
        subscription_token,
        subscriber_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[tracing::instrument(
    name = "Send a confirmation email to a new subscriber",
    skip(email_client, new_subscriber, base_url, subscription_token)
)]
async fn send_confirmation_email(
    email_client: &EmailClient,
    new_subscriber: NewSubscriber,
    base_url: &str,
    subscription_token: &str,
) -> Result<(), reqwest::Error> {
    let confirmation_link = format!(
        "{}/subscriptions/confirm?subscription_token={}",
        base_url, subscription_token
    );
    let plain_body = format!(
        "Welcome to our newsletter!\nVisit {} to confirm your subscription.",
        confirmation_link
    );
    let html_body = format!(
        "Welcome to our newsletter!<br />\
        Click <a href=\"{}\">here</a> to confirm your subscription.",
        confirmation_link
    );
    email_client
        .send_email(&new_subscriber.email, "Welcome!", &html_body, &plain_body)
        .await
}
```

\_(In Chapter 8, we will wrap the two DB inserts in a SQL transaction so partial failures don't leave orphaned rows.)

---

## 7.10 Step 8: The Confirmation Endpoint (`GET /subscriptions/confirm`)

Create `src/routes/subscriptions_confirm.rs` and register it in `src/routes/mod.rs`. Because we use `utoipa-axum`, annotate it with `#[utoipa::path(...)]`:

````rust
// src/routes/subscriptions_confirm.rs
use crate::AppState;
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
};
use uuid::Uuid;

#[derive(serde::Deserialize, utoipa::IntoParams)]
pub struct Parameters {
    pub subscription_token: String,
}

#[utoipa::path(
    get,
    path = "/subscriptions/confirm",
    tag = "subscriptions",
    params(Parameters),
    responses(
        (status = 200, description = "Subscriber confirmed"),
        (status = 401, description = "Invalid or unknown token"),
        (status = 500, description = "Internal server error")
    )
)]
#[tracing::instrument(name = "Confirm a pending subscriber", skip(state, parameters))]
pub async fn confirm(
    State(state): State<AppState>,
    Query(parameters): Query<Parameters>,
) -> impl IntoResponse {
    let id = match get_subscriber_id_from_token(&state.db_pool, &parameters.subscription_token).await {
        Ok(id) => id,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR,
    };

    match id {
        None => StatusCode::UNAUTHORIZED,
        Some(subscriber_id) => {
            if confirm_subscriber(&state.db_pool, subscriber_id).await.is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR;
            }
            StatusCode::OK
        }
    }
}

**Notice the separation of concerns:** `Query<Parameters>` handles extracting and deserializing `?subscription_token=...` before the handler even runs; if the token is missing, Axum automatically returns `400 Bad Request`.

---

With `TestApp` from Step 5, an end-to-end confirmation test in `tests/api/subscriptions_confirm.rs` reads like a specification:

1. Mount a `Mock::given(path("/v3/default/messages")).and(method("POST"))` on `app.email_server`.
2. Call `app.post_subscriptions(...)`.
3. Extract the confirmation link from `app.email_server.received_requests()`.
4. `reqwest::get(confirmation_link).await` and assert `200 OK`.
5. Query `subscriptions` and assert `status == "confirmed"`.

---

## 7.11 Dependencies for Chapter 7

Move `reqwest` from `[dev-dependencies]` to `[dependencies]` in [`Cargo.toml`](../Cargo.toml) and add:

```toml
[dependencies]
rand = "0.9"
reqwest = { version = "0.13.5", default-features = false, features = ["json", "rustls"] }

[dev-dependencies]
wiremock = "0.6"
serde_json = "1.0"
linkify = "0.10"
claims = "0.8"
fake = "4"
```

---

## Summary

- **Incremental `EmailClient`**: Built with `reqwest::Client`, `SecretString` (`secrecy` 0.10), and tested in isolation with `wiremock`.
- **`AppState` + `OpenApiRouter`**: Shares `PgPool`, `EmailClient`, and `base_url` across all Axum handlers while keeping `/docs` up to date.
- **Double Opt-In**: `POST /subscriptions` creates a `pending_confirmation` subscriber + token and emails a link; `GET /subscriptions/confirm` verifies the token and marks the subscriber `confirmed`.
````
