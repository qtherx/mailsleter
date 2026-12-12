# Chapter 8: Error Handling — Production-Grade Errors & Axum (2026 Perspective)

In **Chapter 8**, the book dives into one of the most intellectually rewarding and practically crucial topics in Rust backend engineering: **idiomatic error handling**.

Coming from Python, where errors are exceptions (`raise Exception(...)`) that bubble up implicitly, Rust forces us to treat errors as explicit values (`Result<T, E>`). Chapter 8 teaches how to design error types that serve two fundamentally different audiences:
1. **The User / API Consumer**: Needs concise, actionable status codes (e.g. `400 Bad Request`, `401 Unauthorized`) without leaking internal implementation details or stack traces.
2. **The Operator / Developer**: Needs deep contextual logging, root cause chain traversal (`Error::source`), and span traces to debug production issues.

---

## 1. High-Level Concepts & Framework Translation

| Concept | `actix-web` (In the Book) | `axum` (Our Stack) | Why `axum` in 2026? |
| :--- | :--- | :--- | :--- |
| **HTTP Error Trait** | `actix_web::ResponseError` (implements `status_code()` and `error_response()`) | `axum::response::IntoResponse` | In Axum, any custom error type that implements `IntoResponse` can be returned directly from handlers using `Result<impl IntoResponse, MyError>`. |
| **Typed Domain Errors** | `thiserror::Error` | `thiserror::Error` | **Identical!** Used for recoverable errors, internal state transitions, and domain-level distinctions. |
| **Opaque / Internal Errors** | `anyhow::Error` wrapped in custom newtype | `anyhow::Error` wrapped in an `AppError` newtype implementing `IntoResponse` | Prevents "Ball-of-Mud" mega-enums where every database or network error is an enum variant. |
| **Contextual Information** | `anyhow::Context` (`.context(...)` or `.with_context(...)`) | `anyhow::Context` | Attaches high-level explanation to a failing step while preserving the underlying root-cause chain. |
| **Logging Responsibility** | Logged centrally inside `ResponseError` implementation | Logged centrally inside `IntoResponse` implementation | Handlers never manually call `tracing::error!` on every error branch. One centralized conversion point logs the entire error cause chain! |

---

## 2. The Golden Rule: `thiserror` vs `anyhow`

A common question for developers entering Rust:

| Crate | Where to use? | Why? |
| :--- | :--- | :--- |
| **`thiserror`** | In libraries, domain modules, and control-flow boundaries | For **typed errors** where the caller needs to match on variants (`match err { SubscribeError::ValidationError(_) => 400, ... }`). |
| **`anyhow`** | In application boundary glue, unexpected crashes, and internal failures | For **unexpected internal errors** where you don't care to inspect the failure programmatically—you just want to attach context, preserve root causes, and report `500 Internal Server Error`. |

---

## 3. Architecture & Axum Error Pipeline

```mermaid
flowchart TD
    Handler["Axum Handler (subscribe)"] -- returns --> Res["Result<StatusCode, SubscribeError>"]
    
    subgraph ErrorType ["SubscribeError (thiserror Enum)"]
        VE["ValidationError(String)<br>(Invalid email or name)"]
        Unexpected["UnexpectedError(anyhow::Error)<br>(DB connection drop, query failure, email timeout)"]
    end
    
    Res -- "Err(SubscribeError)" --> IntoResp["impl IntoResponse for SubscribeError"]
    
    IntoResp -- "ValidationError" --> LogWarn["tracing::warn!(%msg)"] --> R400["HTTP 400 Bad Request<br>(Clean message to client)"]
    IntoResp -- "UnexpectedError" --> LogErr["tracing::error!(err = ?error_chain)<br>(Full root-cause chain to logs)"] --> R500["HTTP 500 Internal Server Error<br>(Opaque message to client)"]
```

---

## 4. Step-by-Step Implementation in Axum

### Step 1: Reproduce & Test a Fatal Database Error (`tests/api/subscriptions.rs`)

Before changing any production code, add a test in [`tests/api/subscriptions.rs`](../tests/api/subscriptions.rs) that sabotages the database to trigger a `500 Internal Server Error`:

```rust
#[tokio::test]
async fn subscribe_fails_if_there_is_a_fatal_database_error() {
    let app = spawn_app().await;
    let body = "name=le%20guin&email=ursula_le_guin%40gmail.com";

    // Sabotage the database
    sqlx::query!("ALTER TABLE subscription_tokens DROP COLUMN subscription_token;")
        .execute(&app.db_pool)
        .await
        .unwrap();

    let response = app.post_subscriptions(body.into()).await;
    assert_eq!(response.status().as_u16(), 500);
}
```

### Step 2: Writing an Error Root-Cause Formatter (`src/utils.rs`)

Create `src/utils.rs` (and add `pub mod utils;` to [`src/lib.rs`](../src/lib.rs)) so operators can see the entire causal chain of an error (e.g. *Failed to store confirmation token* -> *caused by: column "subscription_token" does not exist*):

```rust
// Helper function to print an error and all its underlying sources
pub fn error_chain_fmt(
    e: &impl std::error::Error,
    f: &mut std::fmt::Formatter<'_>,
) -> std::fmt::Result {
    writeln!(f, "{}\n", e)?;
    let mut current = e.source();
    while let Some(cause) = current {
        writeln!(f, "Caused by:\n\t{}", cause)?;
        current = cause.source();
    }
    Ok(())
}
```

**Why start here?** In Rust, `Display` is for end-users (short, clean) while `Debug` is for operators (full causal chain). Without `error_chain_fmt`, logs only show the top-level message (e.g., *"Failed to store subscriber"*) and hide the underlying Postgres or network root cause.

---

### Step 3: Defining Domain Errors with `thiserror` (`src/routes/subscriptions.rs`)

Instead of creating a giant enum with every possible SQL and HTTP error, we design a focused error enum for the `/subscriptions` endpoint:

```rust
// src/routes/subscriptions.rs
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};

#[derive(thiserror::Error)]
pub enum SubscribeError {
    #[error("{0}")]
    ValidationError(String),
    #[error(transparent)]
    UnexpectedError(#[from] anyhow::Error),
}

impl std::fmt::Debug for SubscribeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        crate::utils::error_chain_fmt(self, f)
    }
}
```

**Why `thiserror` + `anyhow::Error` together?** `ValidationError` is a caller-facing error we want to handle explicitly (return `400 Bad Request`), whereas `UnexpectedError` wraps any internal failure (`sqlx`, `reqwest`) via `#[from] anyhow::Error` so we don't leak internal details or bloat the enum with every possible error type.

---

### Step 4: Implementing `IntoResponse` for `SubscribeError` (Centralized Logging & Status Codes)

This is where the magic happens in Axum. Instead of scattering `tracing::error!` everywhere, `IntoResponse` handles logging and converts the error into an HTTP response:

```rust
impl IntoResponse for SubscribeError {
    fn into_response(self) -> Response {
        match self {
            SubscribeError::ValidationError(message) => {
                // Client error: informative log at WARN level, return 400
                tracing::warn!(%message, "Validation error occurred");
                (StatusCode::BAD_REQUEST, message).into_response()
            }
            SubscribeError::UnexpectedError(ref err) => {
                // Internal operator error: log full chain at ERROR level, return 500
                tracing::error!(
                    error.cause_chain = ?self,
                    "Unexpected error occurred processing subscription request"
                );
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "An unexpected error occurred. Please try again later.",
                )
                    .into_response()
            }
        }
    }
}
```

---

### Step 5: SQL Transactions + Clean Axum Handler (`src/routes/subscriptions.rs`)

First, update `insert_subscriber` and `insert_token` in [`src/routes/subscriptions.rs`](../src/routes/subscriptions.rs) to accept `transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>` instead of `&PgPool` (in `sqlx 0.9`, pass `&mut **transaction` to `.fetch_one(...)` / `.execute(...)`). Wrapping both inserts in a transaction ensures a failure in `insert_token` rolls back `insert_subscriber` instead of leaving an orphaned `pending_confirmation` row.

Now our handler code reads like clean, linear Python, with 100% compile-time type safety:

```rust
use anyhow::Context;
use axum::extract::{Form, State};
use crate::startup::AppState;
use crate::domain::NewSubscriber;

#[tracing::instrument(
    name = "Adding a new subscriber",
    skip(form, state),
    fields(
        subscriber_email = %form.email,
        subscriber_name = %form.name
    )
)]
pub async fn subscribe(
    State(state): State<AppState>,
    Form(form): Form<FormData>,
) -> Result<StatusCode, SubscribeError> {
    // 1. Validation: maps failure to SubscribeError::ValidationError
    let new_subscriber: NewSubscriber = form
        .try_into()
        .map_err(SubscribeError::ValidationError)?;

    // 2. Database transaction: context() wraps sqlx::Error into anyhow::Error
    let mut transaction = state
        .db_pool
        .begin()
        .await
        .context("Failed to acquire a Postgres connection from the pool")?;

    let subscriber_id = insert_subscriber(&mut transaction, &new_subscriber)
        .await
        .context("Failed to insert new subscriber in the database.")?;

    let subscription_token = generate_subscription_token();
    insert_token(&mut transaction, subscriber_id, &subscription_token)
        .await
        .context("Failed to store confirmation token for subscriber.")?;

    transaction
        .commit()
        .await
        .context("Failed to commit SQL transaction to store a new subscriber.")?;

    // 3. Send confirmation email
    send_confirmation_email(
        &state.email_client,
        new_subscriber,
        &state.base_url,
        &subscription_token,
    )
    .await
    .context("Failed to send a confirmation email.")?;

    Ok(StatusCode::OK)
}
```

---

### Step 6: The Generic `AppError` Pattern for `confirm` (`src/error.rs` & `src/routes/subscription_confirm.rs`)

For auxiliary handlers where creating bespoke error enums like `SubscribeError` is overkill, modern Axum code often uses a general-purpose `AppError` wrapper around `anyhow::Error`:

```rust
// src/error.rs
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};

pub struct AppError(anyhow::Error);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        tracing::error!(
            error.cause_chain = ?self.0,
            "Internal server error"
        );
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong",
        )
            .into_response()
    }
}

// Allows any error convertible to anyhow::Error to use ? in handlers returning Result<T, AppError>
impl<E> From<E> for AppError
where
    E: Into<anyhow::Error>,
{
    fn from(err: E) -> Self {
        Self(err.into())
    }
}
```

With `AppError`, any handler can return `Result<impl IntoResponse, AppError>` and seamlessly use `?` on database calls, HTTP requests, or I/O operations!

---

## 5. Dependencies for Chapter 8

```toml
[dependencies]
thiserror = "2.0"
anyhow = "1.0"
```

---

## Summary of Chapter 8 in Axum
1. **Never log errors where they occur**: Avoid cluttering handlers with `match res { Err(e) => { tracing::error!(...); return ... } }`.
2. **Implement `IntoResponse`**: Centralize response translation and logging inside your error's `IntoResponse` block.
3. **Use `thiserror` for Intentional Errors**: For domain errors that change status codes (`400`, `401`, `404`).
4. **Use `anyhow` for Internal Crashes**: Use `.context("...")` to explain what high-level operation failed while preserving the raw driver failure in the logs for operators.
