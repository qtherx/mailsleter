use anyhow::Context;
use axum::{
    extract::{Query, State},
    http::StatusCode,
};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{errors::AppError, startup::AppState};

#[derive(serde::Deserialize, utoipa::IntoParams)]
pub struct Params {
    pub subscription_token: String,
}

#[utoipa::path(
    get,
    path = "/subscriptions/confirm",
    tag = "subscriptions",
    params(Params),
    responses(
        (status = 200, description = "Subscriber confirmed"),
        (status = 401, description = "Invalid or unknown token"),
        (status = 500, description = "Internal server error")
    )
)]
#[tracing::instrument(name = "Confirm a pending subscriber", skip(state, params))]
pub async fn confirm(
    State(state): State<AppState>,
    Query(params): Query<Params>,
) -> Result<StatusCode, AppError> {
    let id = get_subscriber_id_from_token(&state.db_pool, &params.subscription_token)
        .await
        .context("Failed to get subscriber id from token")?;

    match id {
        None => Ok(StatusCode::UNAUTHORIZED),
        Some(subscriber_id) => {
            confirm_subscriber(&state.db_pool, subscriber_id)
                .await
                .context("Failed to confirm subscriber")?;
            Ok(StatusCode::OK)
        }
    }
}

#[tracing::instrument(name = "Get subscriber ID from token", skip(pool))]
pub async fn get_subscriber_id_from_token(
    pool: &PgPool,
    token: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let record = sqlx::query!(
        r#"SELECT subscriber_id FROM subscription_tokens WHERE subscription_token = $1"#,
        token,
    )
    .fetch_optional(pool)
    .await
    .map_err(|e| {
        tracing::error!("Failed to execute query: {:?}", e);
        e
    })?;

    Ok(record.map(|r| r.subscriber_id))
}

#[tracing::instrument(name = "Get subscriber ID from token", skip(pool))]
pub async fn confirm_subscriber(pool: &PgPool, subscriber_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE subscriptions SET status = 'confirmed' WHERE id = $1"#,
        subscriber_id
    )
    .execute(pool)
    .await
    .map_err(|e| {
        tracing::error!("Failed to execute query: {:?}", e);
        e
    })?;

    Ok(())
}
