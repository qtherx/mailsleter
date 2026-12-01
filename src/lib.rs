use std::net::TcpListener;

use axum::{Router, http::StatusCode, response::IntoResponse, routing::get};

async fn health() -> impl IntoResponse {
    StatusCode::OK
}

pub fn app() -> Router {
    Router::new().route("/health", get(health))
}

pub fn run(
    listener: TcpListener,
) -> Result<impl Future<Output = Result<(), std::io::Error>>, std::io::Error> {
    listener.set_nonblocking(true)?;
    let tokio_listener = tokio::net::TcpListener::from_std(listener)?;
    let router = app();

    Ok(async move { axum::serve(tokio_listener, router).await })
}
