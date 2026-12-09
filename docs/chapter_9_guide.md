# Chapter 9: Naive Newsletter Delivery — Building Endpoints & Axum Translation

In **Chapter 9**, we fulfill our second core user story:
> *As the blog author, I want to publish a newsletter issue to all confirmed subscribers.*

We implement the `POST /newsletters` endpoint. This chapter is called *"Naive"* because it sends emails directly inside the HTTP request handler via a loop over the database rows. While simple, it highlights the immediate operational and consistency problems that arise when doing long-running background work synchronously inside an HTTP handler (which paves the way for idempotency, worker queues, and transactions in Chapters 10 and 11).

---

## 1. High-Level Concepts & Framework Translation

| Concept | `actix-web` (In the Book) | `axum` (Our Stack) | Why `axum` in 2026? |
| :--- | :--- | :--- | :--- |
| **JSON Request Extractor** | `web::Json<BodyData>` | `axum::Json<BodyData>` | Clean serde-deserialized JSON bodies. Automatically returns `422 Unprocessable Entity` or `400 Bad Request` on malformed JSON. |
| **Error Handling** | Custom enum implementing `ResponseError` | Custom enum implementing `IntoResponse` | Direct mapping of failure states to status codes using `anyhow` + `thiserror`. |
| **Wiremock Scoped Mocks** | `Mock::given(...).mount(&server)` | `Mock::given(...).mount(&server)` | Wiremock is HTTP-client and framework agnostic. |
| **State Sharing** | `web::Data<PgPool>`, `web::Data<EmailClient>` | `State(state): State<AppState>` | Axum extracts both `db_pool` and `email_client` from the single strongly-typed `AppState`. |

---

## 2. Chapter 9 Architecture & Flow

```mermaid
sequenceDiagram
    autonumber
    actor Author as Blog Author
    participant Axum as Axum API (POST /newsletters)
    participant DB as PostgreSQL
    participant Wiremock as Wiremock (Mock Email API)

    Author->>Axum: POST /newsletters { title, text, html }
    Axum->>DB: SELECT email FROM subscriptions WHERE status = 'confirmed'
    DB-->>Axum: List of confirmed subscriber emails
    loop For each confirmed subscriber
        Axum->>Wiremock: POST /email (Send issue)
        Wiremock-->>Axum: 200 OK
    end
    Axum-->>Author: 200 OK
```

---

## 3. Step-by-Step Implementation in Axum

### Step 1: The Request Body Schema

The newsletter endpoint expects a JSON payload:
```rust
// src/routes/newsletters.rs
#[derive(serde::Deserialize)]
pub struct BodyData {
    pub title: String,
    pub content: Content,
}

#[derive(serde::Deserialize)]
pub struct Content {
    pub html: String,
    pub text: String,
}
```

---

### Step 2: Modeling the Domain & Fetching Confirmed Subscribers

We fetch only confirmed subscribers and guarantee their email addresses are valid `SubscriberEmail` instances:

```rust
use crate::domain::SubscriberEmail;
use sqlx::PgPool;

struct ConfirmedSubscriber {
    email: SubscriberEmail,
}

#[tracing::instrument(name = "Get confirmed subscribers", skip(pool))]
async fn get_confirmed_subscribers(
    pool: &PgPool,
) -> Result<Vec<Result<ConfirmedSubscriber, anyhow::Error>>, anyhow::Error> {
    let rows = sqlx::query!(
        r#"
        SELECT email
        FROM subscriptions
        WHERE status = 'confirmed'
        "#
    )
    .fetch_all(pool)
    .await?;

    // Map each string to SubscriberEmail
    let confirmed_subscribers = rows
        .into_iter()
        .map(|r| match SubscriberEmail::parse(r.email) {
            Ok(email) => Ok(ConfirmedSubscriber { email }),
            Err(error) => Err(anyhow::anyhow!(error)),
        })
        .collect();

    Ok(confirmed_subscribers)
}
```

**Why `Vec<Result<ConfirmedSubscriber, anyhow::Error>>`?** If one row in the database has a corrupted email, we shouldn't crash the entire newsletter send for everyone else. Returning a `Result` per row lets the handler log a warning for bad rows and keep sending to valid subscribers.

---

### Step 3: Error Handling with `thiserror` & `IntoResponse`

We build an explicit error enum for `publish_newsletter`:

```rust
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};

#[derive(thiserror::Error)]
pub enum PublishError {
    #[error(transparent)]
    UnexpectedError(#[from] anyhow::Error),
}

impl std::fmt::Debug for PublishError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        crate::utils::error_chain_fmt(self, f)
    }
}

impl IntoResponse for PublishError {
    fn into_response(self) -> Response {
        match self {
            PublishError::UnexpectedError(ref err) => {
                tracing::error!(
                    error.cause_chain = ?self,
                    "Failed to publish newsletter issue"
                );
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal server error",
                )
                    .into_response()
            }
        }
    }
}
```

---

### Step 4: The Axum Handler (`POST /newsletters`)

Now we wire the handler using `Json` and `State` extractors:

```rust
use anyhow::Context;
use axum::{
    extract::State,
    http::StatusCode,
    Json,
};
use crate::startup::AppState;

#[tracing::instrument(
    name = "Publish a newsletter issue",
    skip(state, body),
    fields(newsletter_title = %body.title)
)]
pub async fn publish_newsletter(
    State(state): State<AppState>,
    Json(body): Json<BodyData>,
) -> Result<StatusCode, PublishError> {
    let subscribers = get_confirmed_subscribers(&state.db_pool)
        .await
        .context("Failed to get confirmed subscribers")?;

    for subscriber in subscribers {
        match subscriber {
            Ok(subscriber) => {
                state
                    .email_client
                    .send_email(
                        &subscriber.email,
                        &body.title,
                        &body.content.html,
                        &body.content.text,
                    )
                    .await
                    .with_context(|| {
                        format!("Failed to send newsletter issue to {}", subscriber.email.as_ref())
                    })?;
            }
            Err(error) => {
                // If the DB has invalid email data, log warning but don't abort entire loop
                tracing::warn!(
                    error.cause_chain = ?error,
                    "Skipping a confirmed subscriber with an invalid stored email."
                );
            }
        }
    }

    Ok(StatusCode::OK)
}
```

**Why send in a loop here?** This is intentionally the *naive* implementation: it proves the end-to-end flow works, while exposing the exact problems (timeouts, partial failures, no retries) that motivate Chapters 10 and 11.

---

### Step 5: Registering the Route in Axum Router

```rust
// src/startup.rs
use axum::routing::post;

pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/health_check", get(health_check))
        .route("/subscriptions", post(subscribe))
        .route("/subscriptions/confirm", get(confirm))
        .route("/newsletters", post(publish_newsletter)) // <-- New endpoint
        .with_state(state)
}
```

---

### Step 6: Integration Tests in `tests/api/newsletter.rs`

Using our reusable `TestApp` harness:
1. Ensure unconfirmed subscribers do **not** receive emails.
2. Ensure confirmed subscribers **do** receive emails.
3. Ensure invalid payloads return `400 Bad Request` or `422 Unprocessable Entity`.

```rust
// tests/api/newsletter.rs
use crate::helpers::{spawn_app, ConfirmationLinks, TestApp};
use wiremock::matchers::{any, method, path};
use wiremock::{Mock, ResponseTemplate};

#[tokio::test]
async fn newsletters_are_not_delivered_to_unconfirmed_subscribers() {
    // Arrange
    let app = spawn_app().await;
    create_unconfirmed_subscriber(&app).await;

    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        // We assert that no emails are fired to the external mock server!
        .expect(0)
        .mount(&app.email_server)
        .await;

    // Act
    let newsletter_request_body = serde_json::json!({
        "title": "Newsletter title",
        "content": {
            "text": "Newsletter body as plain text",
            "html": "<p>Newsletter body as HTML</p>",
        }
    });

    let response = app.post_publish_newsletter(&newsletter_request_body).await;

    // Assert
    assert_eq!(response.status().as_u16(), 200);
}

#[tokio::test]
async fn newsletters_are_delivered_to_confirmed_subscribers() {
    // Arrange
    let app = spawn_app().await;
    create_confirmed_subscriber(&app).await;

    Mock::given(path("/email"))
        .and(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&app.email_server)
        .await;

    // Act
    let newsletter_request_body = serde_json::json!({
        "title": "Newsletter title",
        "content": {
            "text": "Newsletter body as plain text",
            "html": "<p>Newsletter body as HTML</p>",
        }
    });

    let response = app.post_publish_newsletter(&newsletter_request_body).await;

    // Assert
    assert_eq!(response.status().as_u16(), 200);
}
```

---

## 4. Why This Approach is "Naive" (The Road to Production)

Chapter 9 purposefully exposes critical architectural limitations of doing batch processing synchronously inside HTTP handlers:

1. **Security / Authentication:** Right now, *anyone on the public internet* can trigger `POST /newsletters` and send emails to everyone! (Addressed in **Chapter 10** with authentication).
2. **Request Timeouts:** If you have 50,000 subscribers and an email API call takes 100ms, the HTTP request will take over 80 minutes to complete! HTTP clients and load balancers will timeout after 30-60 seconds.
3. **Partial Failures & Retries:** If the server crashes on subscriber 2,500 out of 5,000, retrying the endpoint will spam the first 2,500 subscribers a second time! (Addressed in **Chapter 11** with Idempotency Keys and Background Workers).
