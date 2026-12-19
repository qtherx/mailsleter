# Chapter 11: Fault-Tolerant Workflows — Idempotency, Background Workers & Axum (2026 Perspective)

**Chapter 11** is the grand finale of *Zero to Production in Rust*. It transforms our application from a standard web API into a resilient, **distributed system** capable of surviving network drops, server crashes, and duplicate submissions.

We solve the two biggest operational pitfalls introduced in Chapter 9:
1. **Accidental Duplicate Submissions**: Authors double-clicking the *"Submit"* button or network retries re-sending the same newsletter to thousands of people. (Solved via **Stateful Idempotency Keys**).
2. **HTTP Timeouts & Sync Batch Processing**: Sending 50,000 emails synchronously blocks the HTTP request for minutes and eventually crashes. (Solved via **Transactional Outbox / Background Workers**).

---

## 1. High-Level Concepts & Framework Translation

| Concept | `actix-web` (In the Book) | `axum` (Our Stack) | Why `axum` in 2026? |
| :--- | :--- | :--- | :--- |
| **Response Serialization for Idempotency** | Converting `HttpResponse<BoxBody>` into raw bytes and header arrays using Actix internal body streaming | Consuming Axum's `axum::body::to_bytes` / `Response<Body>` and saving headers + status | Axum uses standard `http::Response` and `http_body::Body` from the `http` crate, making replaying and serializing responses simpler. |
| **Idempotency Key Extraction** | Extracted from HTML form or custom header | Extracted via `HeaderMap` or form body (`IdempotencyKey`) | Clean extractor pattern or direct header extraction. |
| **Transaction Locking** | `sqlx::Transaction` with `SELECT FOR UPDATE` or serializable isolation level | `sqlx::Transaction` | **Identical!** Database concurrency primitives are managed cleanly by SQLx. |
| **Background Workers** | Standalone binary or `tokio::spawn` worker loop in `main.rs` | Dedicated Tokio background loop spawned in `startup.rs` or separate binary | Seamless integration with Tokio tasks and graceful shutdown signals (`tokio_util::sync::CancellationToken`). |

---

## 2. Chapter 11 Architecture

```mermaid
flowchart TD
    Req["POST /admin/newsletters<br>(With Idempotency-Key header)"] --> IdCheck{"Check idempotency_keys table"}
    
    IdCheck -- "Found Complete Response" --> ReturnSaved["Return Cached HTTP Response<br>(Zero side-effects, fast replay)"]
    IdCheck -- "In Flight (Locked)" --> Return409["Concurrent request in progress<br>(Conflict / Retry-Later)"]
    
    IdCheck -- "First Time Request" --> Tx["Begin DB Transaction"]
    Tx --> InsertIssue["Insert into newsletter_issues"]
    Tx --> InsertQueue["Insert jobs into issue_delivery_queue<br>(Transactional Outbox pattern)"]
    Tx --> SaveKey["Save Response in idempotency_keys"]
    Tx --> Commit["Commit Transaction"]
    Commit --> Resp200["Return 200 OK / Redirect to Author"]
    
    subgraph BackgroundWorker ["Asynchronous Background Worker (Tokio Loop)"]
        Poll["Poll issue_delivery_queue (FOR UPDATE SKIP LOCKED)"] --> SendEmail["email_client.send_email(...)"]
        SendEmail --> DeleteQueue["Delete task from queue on success"]
    end
```

---

## 3. Step-by-Step Implementation in Axum

### Step 0: Database Migrations (`idempotency`, `newsletter_issues`, `issue_delivery_queue`)

Chapter 11 introduces three tables via `sqlx migrate add`:

1. **`idempotency`**:
   ```sql
   CREATE TYPE header_pair AS (name TEXT, value BYTEA);

   CREATE TABLE idempotency (
      user_id uuid NOT NULL REFERENCES users(user_id),
      idempotency_key TEXT NOT NULL,
      response_status_code SMALLINT NOT NULL,
      response_headers header_pair[] NOT NULL,
      response_body BYTEA NOT NULL,
      created_at timestamptz NOT NULL,
      PRIMARY KEY(user_id, idempotency_key)
   );
   ```
2. **`newsletter_issues`**:
   ```sql
   CREATE TABLE newsletter_issues (
      newsletter_issue_id uuid NOT NULL,
      title TEXT NOT NULL,
      text_content TEXT NOT NULL,
      html_content TEXT NOT NULL,
      published_at TEXT NOT NULL,
      PRIMARY KEY(newsletter_issue_id)
   );
   ```
3. **`issue_delivery_queue`**:
   ```sql
   CREATE TABLE issue_delivery_queue (
      newsletter_issue_id uuid NOT NULL REFERENCES newsletter_issues(newsletter_issue_id),
      subscriber_email TEXT NOT NULL,
      PRIMARY KEY(newsletter_issue_id, subscriber_email)
   );
   ```

### Step 1: Modeling the `IdempotencyKey` Type

An idempotency key is a client-provided token (usually a UUID or high-entropy string) that uniquely identifies a business intent:

```rust
// src/idempotency/key.rs
#[derive(Debug)]
pub struct IdempotencyKey(String);

impl TryFrom<String> for IdempotencyKey {
    type Error = anyhow::Error;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        if s.is_empty() {
            anyhow::bail!("The idempotency key cannot be empty");
        }
        let max_length = 50;
        if s.len() > max_length {
            anyhow::bail!("The idempotency key cannot be longer than {max_length} characters");
        }
        Ok(Self(s))
    }
}

impl AsRef<str> for IdempotencyKey {
    fn as_ref(&self) -> &str {
        &self.0
    }
}
```

**Why start with a newtype?** Just like `SubscriberName` in Chapter 6, `IdempotencyKey` enforces non-empty and max-length invariants at the boundary so database functions never have to re-validate raw strings.

---

### Step 2: Saving and Replaying Axum HTTP Responses

In Axum, a response can be deconstructed into its status code, headers, and body bytes. We persist this in PostgreSQL so duplicate requests can replay the exact response:

```rust
// src/idempotency/persistence.rs
use axum::{
    body::to_bytes,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use sqlx::{PgPool, Postgres, Transaction};
use super::IdempotencyKey;
use uuid::Uuid;

pub enum NextAction {
    StartProcessing(Transaction<'static, Postgres>),
    ReturnSavedResponse(Response),
}

pub async fn try_processing(
    pool: &PgPool,
    idempotency_key: &IdempotencyKey,
    user_id: Uuid,
) -> Result<NextAction, anyhow::Error> {
    let mut transaction = pool.begin().await?;
    
    // Acquire a row-level lock or insert empty record
    let query = sqlx::query!(
        r#"
        INSERT INTO idempotency (
            user_id,
            idempotency_key,
            created_at
        )
        VALUES ($1, $2, now())
        ON CONFLICT (user_id, idempotency_key) DO NOTHING
        "#,
        user_id,
        idempotency_key.as_ref()
    );
    let n_inserted_rows = transaction.execute(query).await?.rows_affected();

    if n_inserted_rows > 0 {
        // First time seeing this key: proceed with processing!
        Ok(NextAction::StartProcessing(transaction))
    } else {
        // Key already exists: fetch the saved response
        let saved_response = get_saved_response(pool, idempotency_key, user_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Concurrent request in flight"))?;
        Ok(NextAction::ReturnSavedResponse(saved_response))
    }
}

pub async fn save_response(
    mut transaction: Transaction<'static, Postgres>,
    idempotency_key: &IdempotencyKey,
    user_id: Uuid,
    http_response: Response,
) -> Result<Response, anyhow::Error> {
    let (parts, body) = http_response.into_parts();
    // Read the full body bytes (limit to 64KB for safety)
    let body_bytes = to_bytes(body, 64 * 1024).await?;
    let status_code = parts.status.as_u16() as i16;

    let mut headers = Vec::new();
    for (name, value) in &parts.headers {
        headers.push((name.as_str().to_owned(), value.as_bytes().to_owned()));
    }

    sqlx::query!(
        r#"
        UPDATE idempotency
        SET
            response_status_code = $3,
            response_headers = $4,
            response_body = $5
        WHERE
            user_id = $1 AND
            idempotency_key = $2
        "#,
        user_id,
        idempotency_key.as_ref(),
        status_code,
        headers as _,
        body_bytes.as_ref()
    )
    .execute(&mut *transaction)
    .await?;

    transaction.commit().await?;

    // Reconstruct the response so the handler can return it
    let reconstructed_response = Response::from_parts(parts, body_bytes.into());
    Ok(reconstructed_response)
}
```

---

### Step 3: Transactional Outbox Pattern for Email Publishing

Instead of calling `email_client.send_email` in a loop, the HTTP handler simply records the issue and enqueues individual delivery tasks within a single atomic database transaction:

```rust
// src/routes/admin/newsletters/post.rs
use axum::{
    extract::{Extension, State},
    response::{IntoResponse, Redirect},
    Form,
};
use crate::auth::UserId;
use crate::idempotency::{save_response, try_processing, IdempotencyKey, NextAction};
use crate::AppState;

#[derive(serde::Deserialize)]
pub struct FormData {
    title: String,
    text_content: String,
    html_content: String,
    idempotency_key: String,
}

pub async fn publish_newsletter(
    Extension(UserId(user_id)): Extension<UserId>,
    State(state): State<AppState>,
    Form(form): Form<FormData>,
) -> Result<impl IntoResponse, AppError> {
    let idempotency_key: IdempotencyKey = form.idempotency_key.try_into()?;

    // 1. Check idempotency: if already processed, return saved response immediately
    let mut transaction = match try_processing(&state.db_pool, &idempotency_key, user_id).await? {
        NextAction::StartProcessing(t) => t,
        NextAction::ReturnSavedResponse(saved_response) => {
            return Ok(saved_response);
        }
    };

    // 2. Insert into newsletter_issues
    let issue_id = insert_newsletter_issue(
        &mut transaction,
        &form.title,
        &form.text_content,
        &form.html_content,
    )
    .await?;

    // 3. Enqueue delivery tasks for all confirmed subscribers in the same transaction!
    enqueue_delivery_tasks(&mut transaction, issue_id).await?;

    // 4. Save success response to idempotency table and commit transaction
    let response = Redirect::to("/admin/newsletters").into_response();
    let response = save_response(transaction, &idempotency_key, user_id, response).await?;

    Ok(response)
}
```

**Why enqueue inside the same SQL transaction?** If the server crashes between saving the newsletter issue and enqueueing delivery tasks, you'd have a saved issue that never gets sent. Putting both in one transaction guarantees all-or-nothing atomicity (the Transactional Outbox pattern).

---

### Step 4: The Background Worker Loop

The background worker runs independently in its own Tokio task. It polls the database for pending jobs using `SKIP LOCKED` so multiple worker instances can run in parallel without race conditions:

```rust
// src/issue_delivery_worker.rs
use crate::email_client::EmailClient;
use sqlx::{PgPool, Postgres, Transaction};
use std::time::Duration;
use uuid::Uuid;

pub async fn run_worker_until_stopped(
    pool: PgPool,
    email_client: EmailClient,
) -> Result<(), anyhow::Error> {
    loop {
        match try_execute_task(&pool, &email_client).await {
            Ok(ExecutionOutcome::EmptyQueue) => {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(e) => {
                tracing::error!(error.cause_chain = ?e, "Error delivering newsletter issue");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Ok(ExecutionOutcome::TaskCompleted) => {}
        }
    }
}

pub enum ExecutionOutcome {
    TaskCompleted,
    EmptyQueue,
}

async fn try_execute_task(
    pool: &PgPool,
    email_client: &EmailClient,
) -> Result<ExecutionOutcome, anyhow::Error> {
    let mut transaction = pool.begin().await?;

    // Pick 1 task, locking it and skipping any locked by concurrent workers
    let task = dequeue_task(&mut transaction).await?;
    if task.is_none() {
        return Ok(ExecutionOutcome::EmptyQueue);
    }
    let (issue_id, email) = task.unwrap();

    let issue = get_issue(pool, issue_id).await?;
    
    // Deliver email
    email_client
        .send_email(
            &email,
            &issue.title,
            &issue.html_content,
            &issue.text_content,
        )
        .await?;

    // Remove task on success
    delete_task(&mut transaction, issue_id, &email).await?;
    transaction.commit().await?;

    Ok(ExecutionOutcome::TaskCompleted)
}
```

---

### Step 5: Spawning Background Workers on Server Startup & `TestApp` Helper

In [`tests/common/mod.rs`](../tests/common/mod.rs), add `dispatch_all_pending_emails(&self)` on `TestApp` (using `try_execute_task(&self.db_pool, &self.email_client)` in a loop until `ExecutionOutcome::EmptyQueue`) so integration tests can drain the delivery queue deterministically without sleeping (and call `app.cleanup().await` at the end of each test).

In `src/main.rs`, we spawn the background worker alongside our Axum server:

```rust
// In src/main.rs
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // ... setup config, telemetry, connection pools ...

    // 1. Spawn background worker in Tokio runtime
    let worker_pool = connection_pool.clone();
    let worker_email_client = email_client.clone();
    tokio::spawn(async move {
        run_worker_until_stopped(worker_pool, worker_email_client).await
    });

    // 2. Run Axum server
    run(listener, connection_pool, email_client)?.await?;

    Ok(())
}
```

---

## 4. Key Takeaways from Chapter 11

1. **Transactional Outbox Pattern**: Decouples slow, fallible external network requests (email APIs) from fast HTTP transactions. The user gets a response in milliseconds, while workers deliver emails asynchronously.
2. **PostgreSQL as a Reliable Message Queue**: Using `FOR UPDATE SKIP LOCKED` allows PostgreSQL to act as a resilient job queue without needing Kafka or RabbitMQ prematurely.
3. **True Idempotency**: Storing serialized HTTP responses means network retries or author double-clicks return identical responses without re-running business logic or re-sending emails.
4. **Resilience to Crashes**: If the server crashes mid-delivery, uncompleted tasks remain in `issue_delivery_queue` and are safely resumed when the application restarts.
