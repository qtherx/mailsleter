use std::net::TcpListener;

use axum::{
    Router,
    extract::Form,
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct FormData {
    pub email: String,
    pub name: String,
}

async fn health() -> impl IntoResponse {
    StatusCode::OK
}

async fn subscribe(Form(_form): Form<FormData>) -> impl IntoResponse {
    StatusCode::OK
}

pub fn app() -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/subscriptions", post(subscribe))
}

pub fn run(
    listener: TcpListener,
) -> Result<impl Future<Output = Result<(), std::io::Error>>, std::io::Error> {
    listener.set_nonblocking(true)?;
    let tokio_listener = tokio::net::TcpListener::from_std(listener)?;
    let router = app();

    Ok(async move { axum::serve(tokio_listener, router).await })
}
