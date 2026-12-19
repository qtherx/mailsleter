use axum::http::HeaderName;
use secrecy::SecretString;
use sqlx::PgPool;

use crate::email_client::EmailClient;

pub mod auth;
pub mod configuration;
pub mod domain;
pub mod email_client;
pub mod errors;
pub mod idempotency;
pub mod issue_delivery_worker;
pub mod routes;
pub mod startup;
pub mod telemetry;

static REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

#[derive(Clone, Debug)]
pub struct AppState {
    pub db_pool: PgPool,
    pub redis_conn_str: SecretString,
    pub email_client: EmailClient,
    pub base_url: String,
}
