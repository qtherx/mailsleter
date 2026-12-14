use std::net::TcpListener;

use axum::{Router, http::HeaderName};
use sqlx::PgPool;
use tower::ServiceBuilder;
use tower_http::{
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    trace::{DefaultOnResponse, TraceLayer},
};
use tracing::Level;
use utoipa::OpenApi;
use utoipa_axum::{router::OpenApiRouter, routes};
use utoipa_scalar::{Scalar, Servable};

use crate::email_client::EmailClient;

static REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

#[derive(Clone, Debug)]
pub struct AppState {
    pub db_pool: PgPool,
    pub email_client: EmailClient,
    pub base_url: String,
}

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

pub fn app(state: AppState) -> Router {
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

    let (router, api) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(crate::routes::health))
        .routes(routes!(crate::routes::subscribe))
        .routes(routes!(crate::routes::confirm))
        .routes(routes!(crate::routes::publish_newsletter))
        .with_state(state)
        .split_for_parts();

    router
        .merge(Scalar::with_url("/docs", api))
        .layer(middleware_stack)
}

pub fn run(
    listener: TcpListener,
    state: AppState,
) -> Result<impl Future<Output = Result<(), std::io::Error>>, std::io::Error> {
    listener.set_nonblocking(true)?;
    let tokio_listener = tokio::net::TcpListener::from_std(listener)?;
    let router = app(state.clone());

    Ok(async move {
        sqlx::migrate!()
            .run(&state.db_pool)
            .await
            .expect("Failed to migrate the database");
        axum::serve(tokio_listener, router).await
    })
}
