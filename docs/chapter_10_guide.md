# Chapter 10: Securing Our API — Authentication, Sessions & Axum (2026 Perspective)

In **Chapter 10**, we address the most dangerous flaw introduced in Chapter 9: _anyone on the open internet could publish newsletters_.

Chapter 10 builds a complete production-grade authentication and session system:

1. **Password Hashing with Argon2id** (memory-hard, resistant to GPU/ASIC attacks).
2. **CPU-bound vs Async Work**: Using `tokio::task::spawn_blocking` to prevent password hashing from starving Tokio’s async thread pool.
3. **Session-Based Authentication** backed by **Redis**.
4. **Flash Messages & Cookies**: Passing temporary UI messages (e.g. _"Invalid credentials"_) using signed/encrypted cookies.
5. **Axum Middleware & Extractors**: Protecting admin endpoints (`/admin/dashboard`, `/admin/newsletters`, `/admin/password`) using Axum extractors and middleware.

---

## 1. High-Level Concepts & Framework Translation

| Concept                       | `actix-web` (In the Book)                                     | `axum` (Our Stack)                                   | Why `axum` in 2026?                                                                                                            |
| :---------------------------- | :------------------------------------------------------------ | :--------------------------------------------------- | :----------------------------------------------------------------------------------------------------------------------------- |
| **Session Management**        | `actix-session` + `actix-session::storage::RedisSessionStore` | `tower-sessions` + `tower-sessions-redis-store`      | `tower-sessions` is the de-facto standard across the Tokio/Tower ecosystem. Fully integrated with Axum extractors (`Session`). |
| **Flash Messages**            | `actix-web-flash-messages`                                    | `axum-flash` or signed cookies with `tower-cookies`  | Clean extractor pattern: `Flash(messages)` or cookie-backed flash queues.                                                      |
| **Cookie Handling**           | `actix_web::cookie`                                           | `tower-cookies`                                      | Composable Tower middleware layer managing `PrivateCookies` (encrypted) and `SignedCookies`.                                   |
| **Authentication Middleware** | `actix_web::dev::Transform` / `Service`                       | `axum::middleware::from_fn` or custom Axum Extractor | Axum's `from_fn` makes writing custom auth middleware as simple as writing an async function taking `Request` and `Next`.      |
| **Blocking Password Hashing** | `web::block(...)`                                             | `tokio::task::spawn_blocking(...)`                   | Standard native Tokio utility for offloading CPU-intensive cryptography (`argon2`).                                            |
| **HTTP Redirects**            | `HttpResponse::SeeOther().insert_header(...).finish()`        | `axum::response::Redirect::to("/admin/dashboard")`   | Simple, built-in typed response primitives.                                                                                    |

---

## 2. Chapter 10 Architecture & Flow

```mermaid
flowchart TD
    Req["Incoming Request to /admin/*"] --> SessionLayer["tower-sessions (Redis)<br>(Reads session cookie, loads User ID)"]
    SessionLayer --> AuthMW["Auth Middleware / Extractor<br>(Checks if user_id exists in session)"]

    AuthMW -- "Unauthenticated" --> RedirLogin["Redirect to /login<br>(303 See Other)"]
    AuthMW -- "Authenticated (UserId)" --> Handler["Admin Handler<br>(e.g. /admin/dashboard or /admin/newsletters)"]

    subgraph LoginFlow ["POST /login Flow"]
        PostLogin["POST /login { username, password }"] --> Verify["verify_password_hash<br>(tokio::spawn_blocking + argon2)"]
        Verify -- "Invalid" --> FlashErr["Set Flash Cookie + Redirect /login"]
        Verify -- "Valid" --> SetSession["session.insert('user_id', id).await<br>(Writes session to Redis)"]
        SetSession --> RedirDash["Redirect /admin/dashboard"]
    end
```

---

## 3. Step-by-Step Implementation in Axum

### Step 0: `users` Table Migration & `TestApp` Test User

In _Zero to Production in Rust_, Chapter 10 starts by adding a `users` table migration (`sqlx migrate add create_users_table`):

```sql
CREATE TABLE users (
   user_id uuid PRIMARY KEY,
   username TEXT NOT NULL UNIQUE,
   password_hash TEXT NOT NULL
);
```

In [`tests/api/helpers.rs`](../tests/api/helpers.rs), add `test_user: TestUser` to `TestApp` and insert a test user (with an Argon2 PHC password hash) during `spawn_app()` so integration tests can log in or send Basic Auth headers.

### Step 0b: `TestUser` (`tests/api/helpers.rs`) & HTTP Basic Authentication (`POST /newsletters`)

Before moving to sessions, the book secures `POST /newsletters` with **HTTP Basic Authentication** and adds `TestUser` to `TestApp`:

```rust
// tests/api/helpers.rs
pub struct TestUser {
    pub user_id: Uuid,
    pub username: String,
    pub password: String,
}

impl TestUser {
    pub fn generate() -> Self {
        Self {
            user_id: Uuid::now_v7(),
            username: Uuid::now_v7().to_string(),
            password: Uuid::now_v7().to_string(),
        }
    }

    async fn store(&self, pool: &PgPool) {
        let password_hash = argon2::Argon2::default()
            .hash_password(self.password.as_bytes())
            .unwrap()
            .to_string();
        sqlx::query!(
            "INSERT INTO users (user_id, username, password_hash) VALUES ($1, $2, $3)",
            self.user_id,
            self.username,
            password_hash,
        )
        .execute(pool)
        .await
        .expect("Failed to store test user.");
    }
}
```

In `src/routes/newsletters.rs`, extract `headers: axum::http::HeaderMap`, parse `Authorization: Basic <base64>` into `Credentials { username, password: SecretString }`, and call `validate_credentials(credentials, &state.db_pool).await`:

- On `PublishError::AuthError(_)`: return `401 Unauthorized` with header `WWW-Authenticate: Basic realm="publish"`.
- Add integration tests in `tests/api/newsletter.rs`: `requests_missing_authorization_are_rejected`, `non_existing_user_is_rejected`, and `invalid_password_is_rejected`.

### Step 1: Safe Password Hashing with Argon2 & `spawn_blocking`

Argon2 is intentionally CPU- and memory-intensive to thwart brute-force attacks. **Never run Argon2 directly in an async function**, as it blocks the Tokio worker thread and stops other requests from being handled!

```rust
// src/authentication/password.rs
use argon2::{
    password_hash::{PasswordHash, PasswordVerifier},
    Argon2,
};
use secrecy::{ExposeSecret, SecretString};

#[tracing::instrument(name = "Verify password hash", skip(expected_password_hash, password_candidate))]
pub async fn verify_password_hash(
    expected_password_hash: SecretString,
    password_candidate: SecretString,
) -> Result<(), anyhow::Error> {
    // Offload CPU-heavy computation to Tokio's dedicated blocking thread pool
    tokio::task::spawn_blocking(move || {
        let expected_hash = PasswordHash::new(expected_password_hash.expose_secret())
            .map_err(|e| anyhow::anyhow!("Invalid password hash: {e}"))?;

        Argon2::default()
            .verify_password(password_candidate.expose_secret().as_bytes(), &expected_hash)
            .map_err(|e| anyhow::anyhow!("Password verification failed: {e}"))
    })
    .await?
}
```

**Why `spawn_blocking`?** Argon2 is intentionally CPU-intensive. Running it directly on an async Tokio worker thread would block all other concurrent HTTP requests on that thread. Offloading it to Tokio's blocking thread pool keeps the server responsive.

---

### Step 2: Session Management with `tower-sessions` & Redis

In modern Rust / Axum, **`tower-sessions`** is the gold standard for Redis-backed sessions:

```rust
// In src/startup.rs
use tower_sessions::{SessionManagerLayer, Expiry};
use tower_sessions_redis_store::{fred::prelude::*, RedisStore};

pub async fn build_session_layer(redis_uri: &str) -> SessionManagerLayer<RedisStore> {
    let config = RedisConfig::from_url(redis_uri).expect("Failed to parse Redis URL");
    let client = Client::new(config, None, None, None);
    let _conn = client.connect();
    client.wait_for_connect().await.expect("Failed to connect to Redis");

    let session_store = RedisStore::new(client);
    SessionManagerLayer::new(session_store)
        .with_secure(false) // true in production with HTTPS
        .with_expiry(Expiry::OnInactivity(time::Duration::minutes(15)))
}
```

---

### Step 3: Login Handler with Flash Messages & Sessions

When authentication succeeds, we insert the `user_id` into the Redis session and redirect. If it fails, we set a flash message:

```rust
// src/routes/login/post.rs
use axum::{
    extract::State,
    response::{IntoResponse, Redirect},
    Form,
};
use tower_sessions::Session;
use secrecy::SecretString;
use crate::authentication::{validate_credentials, AuthError, Credentials};
use crate::startup::AppState;

#[derive(serde::Deserialize)]
pub struct FormData {
    pub username: String,
    pub password: SecretString,
}

pub async fn login(
    State(state): State<AppState>,
    session: Session,
    Form(form): Form<FormData>,
) -> Result<impl IntoResponse, LoginError> {
    let credentials = Credentials {
        username: form.username,
        password: form.password,
    };

    match validate_credentials(credentials, &state.db_pool).await {
        Ok(user_id) => {
            // Prevent session fixation attack: cycle session key
            session.cycle_id().await.map_err(|e| anyhow::anyhow!(e))?;
            session.insert("user_id", user_id).await.map_err(|e| anyhow::anyhow!(e))?;
            Ok(Redirect::to("/admin/dashboard"))
        }
        Err(e) => {
            let error_msg = match e {
                AuthError::InvalidCredentials(_) => "Authentication failed",
                AuthError::UnexpectedError(_) => "Internal error",
            };
            // Set flash message for display on GET /login
            session.insert("flash", error_msg).await.map_err(|e| anyhow::anyhow!(e))?;
            Ok(Redirect::to("/login"))
        }
    }
}
```

---

### Step 4: Protecting Admin Routes with Axum Middleware

In Axum, protecting routes is accomplished using `axum::middleware::from_fn`:

```rust
// src/authentication/middleware.rs
use axum::{
    extract::Request,
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};
use tower_sessions::Session;
use uuid::Uuid;

#[derive(Clone, Copy)]
pub struct UserId(pub Uuid);

pub async fn reject_anonymous_users(
    session: Session,
    mut request: Request,
    next: Next,
) -> Response {
    match session.get::<Uuid>("user_id").await {
        Ok(Some(user_id)) => {
            // Store UserId in request extensions so downstream handlers can access it!
            request.extensions_mut().insert(UserId(user_id));
            next.run(request).await
        }
        _ => Redirect::to("/login").into_response(),
    }
}
```

**Why insert `UserId` into request extensions?** Instead of re-querying the session in every protected handler, the middleware validates the session once and attaches a typed `UserId` to the request. Downstream handlers can then extract it with compile-time safety.

---

### Step 5: Composing Protected Admin Routes in `src/startup.rs` (`OpenApiRouter`)

Axum allows scoping middleware to specific route trees effortlessly:

```rust
// src/startup.rs
use axum::{
    middleware::from_fn,
    routing::{get, post},
    Router,
};
use crate::authentication::middleware::reject_anonymous_users;

pub fn app(state: AppState, session_layer: SessionManagerLayer<RedisStore>) -> Router {
    // 1. Admin router (protected)
    let admin_routes = Router::new()
        .route("/dashboard", get(admin_dashboard))
        .route("/newsletters", get(publish_newsletter_form).post(publish_newsletter))
        .route("/password", get(change_password_form).post(change_password))
        .route("/logout", post(logout))
        .layer(from_fn(reject_anonymous_users));

    // 2. Main router
    Router::new()
        .route("/health_check", get(health_check))
        .route("/subscriptions", post(subscribe))
        .route("/subscriptions/confirm", get(confirm))
        .route("/login", get(login_form).post(login))
        // Mount protected admin endpoints under /admin
        .nest("/admin", admin_routes)
        .layer(session_layer) // Handles session cookie & Redis retrieval
        .with_state(state)
}
```

---

### Step 6: Accessing Authenticated User in Handlers

Handlers inside `/admin/*` can now inject `Extension(UserId(user_id))` cleanly:

```rust
// src/routes/admin/dashboard.rs
use axum::{
    extract::{Extension, State},
    response::Html,
};
use crate::authentication::middleware::UserId;
use crate::startup::AppState;

pub async fn admin_dashboard(
    Extension(UserId(user_id)): Extension<UserId>,
    State(state): State<AppState>,
) -> Result<Html<String>, AppError> {
    let username = get_username(user_id, &state.db_pool).await?;

    Ok(Html(format!(
        r#"<!DOCTYPE html>
        <html lang="en">
        <head><title>Admin dashboard</title></head>
        <body>
            <p>Welcome {username}!</p>
            <p>Available actions:</p>
            <ol>
                <li><a href="/admin/newsletters">Send a newsletter issue</a></li>
                <li><a href="/admin/password">Change password</a></li>
                <li>
                    <form name="logoutForm" action="/admin/logout" method="post">
                        <input type="submit" value="Logout">
                    </form>
                </li>
            </ol>
        </body>
        </html>"#
    )))
}
```

---

## 4. Dependencies for Chapter 10

```toml
[dependencies]
# Password hashing
argon2 = { version = "0.5", features = ["std"] }

# Sessions & Redis
tower-sessions = "0.14"
tower-sessions-redis-store = "0.15"

# Time formatting for cookies
time = "0.3"
```

---

## Summary of Chapter 10 in Axum

1. **CPU Safety**: We wrapped `Argon2` verification in `tokio::task::spawn_blocking` to protect Tokio async workers from blocking.
2. **Session Security**: Used `tower-sessions` backed by Redis, cycling the session ID upon login to prevent session fixation.
3. **Clean Route Protection**: Implemented `reject_anonymous_users` via Axum's `from_fn` middleware, passing the validated `UserId` down to handlers using request `Extension`.
4. **Complete Admin Suite**: Built login, logout, password change, and secured the newsletter publishing flow!

---

## Beyond Chapter 10: Industry-Standard Auth Crates (JWT, OAuth2, MFA)

- **JWT (Stateless Tokens):**
  - `jsonwebtoken` — encoding, decoding, and validating JWTs (HS256, RS256, EdDSA, etc.).
- **OAuth2 / OpenID Connect (OIDC):**
  - `oauth2` — strongly-typed OAuth2 client (Authorization Code, PKCE, Refresh Tokens).
  - `openidconnect` — built on top of `oauth2` for full OIDC (ID tokens, JWKS discovery, Google/GitHub/Auth0/Keycloak login).
- **MFA (TOTP / WebAuthn):**
  - `totp-rs` — Time-based One-Time Passwords (Google Authenticator / Authy, QR code generation).
  - `webauthn-rs` — Passkeys / FIDO2 / WebAuthn hardware keys.
