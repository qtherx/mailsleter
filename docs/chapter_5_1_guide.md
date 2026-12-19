# Chapter 5.1: OpenAPI Documentation with `utoipa`, `utoipa-axum`, and `utoipa-swagger-ui`

Before moving on to Chapter 6, let's add interactive OpenAPI documentation to `mailsleter` using **`utoipa`**, **`utoipa-axum`**, and **`utoipa-swagger-ui`**.

With `utoipa-axum`, you don't have to maintain a separate list of paths in `#[openapi(paths(...))]`—`OpenApiRouter` automatically collects routes as you register them.

---

## 5.1.1 Dependencies (`Cargo.toml`)

Add `utoipa`, `utoipa-axum`, and `utoipa-swagger-ui` (with the `axum` feature) to `[dependencies]`:

```toml
utoipa = { version = "5", features = ["axum_extras"] }
utoipa-axum = "0.2"
utoipa-swagger-ui = { version = "0.3", features = ["axum"] }
```

---

## 5.1.2 Annotate Request/Response Types & Handlers

### 1. Health Check (`src/routes/healthcheck.rs`)

Add `#[utoipa::path(...)]` to `health`:

```rust
#[utoipa::path(
    get,
    path = "/health_check",
    tag = "health",
    responses(
        (status = 200, description = "Service is healthy")
    )
)]
pub async fn health() -> impl IntoResponse {
    StatusCode::OK
}
```

### 2. Subscriptions (`src/routes/subscriptions.rs`)

Derive `utoipa::ToSchema` on `FormData`, and annotate `subscribe` with `#[utoipa::path(...)]`:

```rust
use utoipa::ToSchema;

#[derive(serde::Deserialize, ToSchema)]
pub struct FormData {
    pub email: String,
    pub name: String,
}

#[utoipa::path(
    post,
    path = "/subscriptions",
    tag = "subscriptions",
    request_body(content = FormData, content_type = "application/x-www-form-urlencoded"),
    responses(
        (status = 200, description = "Subscriber created successfully"),
        (status = 400, description = "Invalid input"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn subscribe(
    State(pool): State<PgPool>,
    Form(form): Form<FormData>,
) -> StatusCode {
    // ... existing handler logic
}
```

---

## 5.1.3 Wire `OpenApiRouter` & Scalar UI in `src/startup.rs`

Define a root `ApiDoc` struct with `#[derive(OpenApi)]`, replace `Router::new()` with `OpenApiRouter::with_openapi(ApiDoc::openapi())`, and mount `SwaggerUi::new("/docs").url("/api-docs/openapi.json", api)`:

```rust
use utoipa::OpenApi;
use utoipa_axum::{router::OpenApiRouter, routes};
use utoipa_scalar::{Scalar, Servable};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Mailsleter API",
        version = "0.1.0",
        description = "Email newsletter service API"
    ),
    tags(
        (name = "health", description = "Health check endpoints"),
        (name = "subscriptions", description = "Newsletter subscription endpoints")
    )
)]
struct ApiDoc;

pub fn app(pool: PgPool) -> Router {
    let middleware_stack = /* ... existing ServiceBuilder ... */;

    let (router, api) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(health))
        .routes(routes!(subscribe))
        .with_state(pool)
        .split_for_parts();

    router
        .merge(SwaggerUi::new("/docs").url("/api-docs/openapi.json", api))
        .layer(middleware_stack)
}
```

---

## 5.1.4 Verify

Run the server locally:

```bash
cargo run
```

Then open:
- **Interactive API Docs (Scalar):** `http://127.0.0.1:8082/docs`
- **Raw OpenAPI JSON:** served automatically by Scalar's embedded spec (or expose `/api-docs/openapi.json` if needed)
