use std::net::TcpListener;

use axum::{Router, middleware::from_fn};
use secrecy::ExposeSecret;
use tower::ServiceBuilder;
use tower_http::{
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    trace::{DefaultOnResponse, TraceLayer},
};
use tower_sessions::{Expiry, SessionManagerLayer};
use tower_sessions_redis_store::{RedisStore, fred::prelude::*};
use tracing::Level;
use utoipa::OpenApi;
use utoipa_axum::{router::OpenApiRouter, routes};
use utoipa_swagger_ui::SwaggerUi;

use crate::{AppState, REQUEST_ID_HEADER};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Mailsleter API",
        version = "0.1.0",
        description = "Email newsletter service API"
    ),
    tags(
        (name = "health", description = "Health check endpoints"),
        (name = "subscriptions", description = "Newsletter subscription endpoints"),
        (name = "auth", description = "Authentication endpoints"),
        (name = "admin", description = "Protected admin endpoints")
    )
)]
struct ApiDoc;

pub fn app(state: AppState, session_layer: SessionManagerLayer<RedisStore<Client>>) -> Router {
    let middleware_stack = ServiceBuilder::new()
        .layer(SetRequestIdLayer::new(
            REQUEST_ID_HEADER.clone(),
            MakeRequestUuid,
        ))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(|request: &axum::http::Request<_>| {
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

    let admin_routes = OpenApiRouter::new()
        .routes(routes!(crate::routes::admin_dashboard))
        .routes(routes!(crate::routes::admin_publish_newsletter_form))
        .routes(routes!(crate::routes::admin_publish_newsletter))
        .routes(routes!(crate::routes::change_password_form))
        .routes(routes!(crate::routes::change_password))
        .routes(routes!(crate::routes::logout))
        .layer(from_fn(crate::auth::reject_anonymous_users))
        .with_state(state.clone());

    let (router, api) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(crate::routes::health))
        .routes(routes!(crate::routes::subscribe))
        .routes(routes!(crate::routes::confirm))
        .routes(routes!(crate::routes::publish_newsletter))
        .routes(routes!(crate::routes::login_form))
        .routes(routes!(crate::routes::login))
        .nest("/admin", admin_routes)
        .with_state(state)
        .split_for_parts();

    router
        .layer(session_layer)
        .merge(SwaggerUi::new("/docs").url("/api-docs/openapi.json", api))
        .layer(middleware_stack)
}

pub async fn build_session_layer(redis_uri: &str) -> SessionManagerLayer<RedisStore<Client>> {
    let config = Config::from_url(redis_uri).expect("Failed to parse Redis URL");
    let client = Client::new(config, None, None, None);

    // client.connect() spawns a background Tokio task that owns and maintains the Redis connection
    // client.wait_for_connect() pauses until that background task finishes the initial TCP handshake and auth
    // so the app doesn't start serving requests before Redis is ready
    let _conn = client.connect();
    client
        .wait_for_connect()
        .await
        .expect("Failed to connect to Redis");

    let session_store = RedisStore::new(client);
    SessionManagerLayer::new(session_store)
        .with_secure(false) // true in production with HTTPS
        .with_expiry(Expiry::OnInactivity(
            tower_sessions::cookie::time::Duration::minutes(15),
        ))
}

pub fn run(
    listener: TcpListener,
    state: AppState,
) -> Result<impl Future<Output = Result<(), std::io::Error>>, std::io::Error> {
    listener.set_nonblocking(true)?;
    let tokio_listener = tokio::net::TcpListener::from_std(listener)?;

    // We are returning Future from synchronous function run() which is being called in main.rs with .await
    Ok(async move {
        let session_layer = build_session_layer(state.redis_conn_str.expose_secret()).await;
        let router = app(state.clone(), session_layer);

        sqlx::migrate!()
            .run(&state.db_pool)
            .await
            .expect("Failed to migrate the database");
        axum::serve(tokio_listener, router).await
    })
}
