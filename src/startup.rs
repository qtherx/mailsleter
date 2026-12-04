use std::net::TcpListener;

use axum::{
    Router,
    routing::{get, post},
};

use crate::routes::{health, subscribe};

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

    Ok(async move {
        let config =
            crate::configuration::get_configuration().expect("Failed to read configuration");
        let pool = sqlx::PgPool::connect(&config.db.url)
            .await
            .expect("Failed to connect to postgres");
        sqlx::migrate!()
            .run(&pool)
            .await
            .expect("Failed to migrate the database");
        axum::serve(tokio_listener, router).await
    })
}
