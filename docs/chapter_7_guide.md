# Chapter 7: Reject Invalid Subscribers #2 — Outbound HTTP, Wiremock & Axum

In **Chapter 7**, our application stops being an isolated island:
1. We build an **outbound HTTP client** (`EmailClient`) using `reqwest` to deliver emails via a third-party email provider (e.g. Postmark/SendGrid).
2. We practice **mocking external HTTP APIs** using **`wiremock`**.
3. We redesign our test suite into an idiomatic, reusable **Black-Box Test Harness (`TestApp`)**.
4. We implement **double opt-in email confirmation**:
   - Subscriptions are inserted with `status = 'pending_confirmation'`.
   - A random crypto-secure token is generated and persisted in `subscription_tokens`.
   - An email is dispatched with a confirmation link containing the token.
   - We implement `GET /subscriptions/confirm?subscription_token=...` to transition the status to `'confirmed'`.

---

## 1. High-Level Concepts & Axum Differences

| Concept | `actix-web` (In the Book) | `axum` (Our Stack) | Why `axum` in 2026? |
| :--- | :--- | :--- | :--- |
| **Injecting `EmailClient`** | `App::new().app_data(web::Data::new(email_client))` | Multi-dependency state via `AppState` struct: `.with_state(app_state)` | Axum state can be a custom struct holding `PgPool`, `EmailClient`, base URL, etc. All strongly typed and checked at compile time. |
| **Extracting Query Parameters** | `web::Query<Parameters>` | `axum::extract::Query<Parameters>` | Straightforward serde-deserialized query strings (`?subscription_token=abc`). |
| **Outbound Connection Pooling** | Single `reqwest::Client` stored in `web::Data` | `reqwest::Client` is cheaply cloneable (`Arc` under the hood) and stored inside `EmailClient` in `AppState`. | High-performance socket reuse across concurrent Tokio tasks. |
| **Testing Harness (`TestApp`)** | `spawn_app` booting Actix server | `spawn_app` booting Axum with dynamic TCP listener, ephemeral PostgreSQL test database, and `wiremock::MockServer`. | Test isolation: Every integration test runs against its own freshly migrated, isolated PostgreSQL database and mock server. |

---

## 2. Architecture & Confirmation Flow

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

## 3. Step-by-Step Implementation

### Step 1: Building the `EmailClient` (`src/email_client.rs`)

We build a dedicated client using `reqwest` with explicit timeouts and connection pooling:

```rust
// src/email_client.rs
use crate::domain::SubscriberEmail;
use reqwest::Client;
use secrecy::{ExposeSecret, Secret};

#[derive(Clone)]
pub struct EmailClient {
    http_client: Client,
    base_url: String,
    sender: SubscriberEmail,
    authorization_token: Secret<String>,
}

impl EmailClient {
    pub fn new(
        base_url: String,
        sender: SubscriberEmail,
        authorization_token: Secret<String>,
        timeout: std::time::Duration,
    ) -> Self {
        let http_client = Client::builder()
            .timeout(timeout)
            .build()
            .expect("Failed to build HTTP client");

        Self {
            http_client,
            base_url,
            sender,
            authorization_token,
        }
    }

    pub async fn send_email(
        &self,
        recipient: &SubscriberEmail,
        subject: &str,
        html_content: &str,
        text_content: &str,
    ) -> Result<(), reqwest::Error> {
        let url = format!("{}/email", self.base_url);
        let request_body = SendEmailRequest {
            from: self.sender.as_ref(),
            to: recipient.as_ref(),
            subject,
            html_body: html_content,
            text_body: text_content,
        };

        self.http_client
            .post(&url)
            .header("X-Postmark-Server-Token", self.authorization_token.expose_secret())
            .json(&request_body)
            .send()
            .await?
            .error_for_status()?;

        Ok(())
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "PascalCase")]
struct SendEmailRequest<'a> {
    from: &'a str,
    to: &'a str,
    subject: &'a str,
    html_body: &'a str,
    text_body: &'a str,
}
```

---

### Step 2: Testing `EmailClient` with `wiremock`

We write unit/component tests in `tests/api/` or `src/email_client.rs` verifying success, timeouts, and error status handling:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok};
    use fake::faker::internet::en::SafeEmail;
    use fake::faker::lorem::en::{Paragraph, Sentence};
    use fake::Fake;
    use wiremock::matchers::{any, header, header_exists, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn send_email_fires_a_request_to_base_url() {
        // Arrange
        let mock_server = MockServer::start().await;
        let email_client = email_client(mock_server.uri());

        Mock::given(header_exists("X-Postmark-Server-Token"))
            .and(header("Content-Type", "application/json"))
            .and(path("/email"))
            .and(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&mock_server)
            .await;

        // Act
        let outcome = email_client
            .send_email(&email(), &subject(), &content(), &content())
            .await;

        // Assert
        assert_ok!(outcome);
    }
}
```

---

### Step 3: Axum Application State (`AppState`)

In Axum, when passing multiple shared dependencies (`PgPool`, `EmailClient`, base URL string), we group them into a single `AppState` struct (or use Axum's `FromRef` pattern):

```rust
// src/startup.rs
use axum::{
    routing::{get, post},
    Router,
};
use sqlx::PgPool;
use crate::email_client::EmailClient;
use crate::routes::{confirm, health_check, subscribe};

#[derive(Clone)]
pub struct AppState {
    pub db_pool: PgPool,
    pub email_client: EmailClient,
    pub base_url: String, // e.g. "http://127.0.0.1:8000" (needed to craft confirmation links)
}

pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/health_check", get(health_check))
        .route("/subscriptions", post(subscribe))
        .route("/subscriptions/confirm", get(confirm))
        .with_state(state)
}
```

---

### Step 4: The Confirmation Endpoint (`GET /subscriptions/confirm`)

In Axum, query parameters are extracted with `Query`:

```rust
// src/routes/subscriptions_confirm.rs
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
};
use crate::startup::AppState;
use uuid::Uuid;

#[derive(serde::Deserialize)]
pub struct Parameters {
    pub subscription_token: String,
}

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
        // Token doesn't exist
        None => StatusCode::UNAUTHORIZED,
        // Token exists -> update subscriber to 'confirmed'
        Some(subscriber_id) => {
            if confirm_subscriber(&state.db_pool, subscriber_id).await.is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR;
            }
            StatusCode::OK
        }
    }
}

async fn get_subscriber_id_from_token(
    pool: &sqlx::PgPool,
    token: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let result = sqlx::query!(
        "SELECT subscriber_id FROM subscription_tokens WHERE subscription_token = $1",
        token
    )
    .fetch_optional(pool)
    .await?;

    Ok(result.map(|r| r.subscriber_id))
}

async fn confirm_subscriber(
    pool: &sqlx::PgPool,
    subscriber_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE subscriptions SET status = 'confirmed' WHERE id = $1"#,
        subscriber_id
    )
    .execute(pool)
    .await?;

    Ok(())
}
```

---

### Step 5: Updating the `subscribe` Handler with Confirmation Links

When a subscriber signs up, we:
1. Insert them with status `pending_confirmation`.
2. Generate a random 25-character alphanumerical token (`rand::distributions::Alphanumeric`).
3. Store the token in `subscription_tokens`.
4. Dispatch an email using `email_client.send_email`:

```rust
// Inside subscribe handler:
let subscription_token = generate_subscription_token();
store_token(&state.db_pool, subscriber_id, &subscription_token).await?;

send_confirmation_email(
    &state.email_client,
    new_subscriber,
    &state.base_url,
    &subscription_token,
).await?;
```

---

### Step 6: Upgrading the Integration Test Suite (`tests/api/helpers.rs`)

Our test suite becomes a gold-standard black-box harness:
- Spins up a real Axum server on a random port.
- Creates a dedicated, brand-new PostgreSQL database for **this exact test**.
- Boots a dedicated `wiremock::MockServer` to intercept emails.
- Exposes helper methods to send requests and inspect intercepted emails!

```rust
// tests/api/helpers.rs
pub struct TestApp {
    pub address: String,
    pub db_pool: PgPool,
    pub email_server: MockServer,
    pub port: u16,
}

impl TestApp {
    pub async fn post_subscriptions(&self, body: String) -> reqwest::Response {
        reqwest::Client::new()
            .post(&format!("{}/subscriptions", &self.address))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .expect("Failed to execute request.")
    }
}
```

Now our end-to-end confirmation test looks remarkably clean:
```rust
#[tokio::test]
async fn subscribe_sends_a_confirmation_email_with_a_link() {
    // Arrange
    let app = spawn_app().await;
    let body = "name=le%20guin&email=ursula_le_guin%40gmail.com";

    Mock::given(path("/email"))
        .and(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&app.email_server)
        .await;

    // Act
    app.post_subscriptions(body.into()).await;

    // Assert: Check intercepted email body has confirmation link
    let email_request = &app.email_server.received_requests().await.unwrap()[0];
    let confirmation_links = app.get_confirmation_links(email_request);

    // Follow confirmation link
    let response = reqwest::get(confirmation_links.html).await.unwrap();
    assert_eq!(response.status().as_u16(), 200);
}
```

---

## 4. Dependencies for Chapter 7

```toml
[dependencies]
rand = { version = "0.8", features = ["std_rng"] }
reqwest = { version = "0.12", default-features = false, features = ["json", "rustls-tls"] }

[dev-dependencies]
wiremock = "0.6"
serde_json = "1.0"
linkify = "0.10" # Extracts URLs from email text/html
```

---

## Summary
In Chapter 7, Axum makes managing state and query parameters painless:
1. **`AppState` struct**: holds all shared resources (`PgPool`, `EmailClient`, `base_url`).
2. **`Query` extractor**: effortlessly parses query strings in `GET /subscriptions/confirm`.
3. **`wiremock`**: provides deterministic, mockable HTTP testing for external services.
4. **Complete Double Opt-in**: Our newsletter now securely validates subscriber consent before sending any newsletters!
