use axum::http::StatusCode;

use crate::errors::AppError;

#[utoipa::path(
    get,
    path = "/health",
    tag = "health",
    responses(
        (status = 200, description = "Service is healthy")
    )
)]
pub async fn health() -> Result<StatusCode, AppError> {
    Ok(StatusCode::OK)
}
