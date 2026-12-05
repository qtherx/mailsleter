use std::net::TcpListener;

use axum::{
    Router,
    routing::{get, post},
};
use sqlx::PgPool;

use crate::routes::{health, subscribe};

pub fn app(pool: PgPool) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/subscriptions", post(subscribe))
        .with_state(pool)
}

pub fn run(
    listener: TcpListener,
    pool: PgPool,
) -> Result<impl Future<Output = Result<(), std::io::Error>>, std::io::Error> {
    listener.set_nonblocking(true)?;
    let tokio_listener = tokio::net::TcpListener::from_std(listener)?;
    let router = app(pool.clone());

    Ok(async move {
        sqlx::migrate!()
            .run(&pool)
            .await
            .expect("Failed to migrate the database");
        axum::serve(tokio_listener, router).await
    })
}
