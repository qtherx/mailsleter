use anyhow::Context;
use axum::{
    extract::{Extension, State},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use sqlx::PgPool;
use uuid::Uuid;

use crate::auth::UserId;
use crate::startup::AppState;

#[derive(thiserror::Error, Debug)]
pub enum AdminError {
    #[error(transparent)]
    UnexpectedError(#[from] anyhow::Error),
}

impl IntoResponse for AdminError {
    fn into_response(self) -> Response {
        (StatusCode::INTERNAL_SERVER_ERROR, "Internal server error").into_response()
    }
}

#[tracing::instrument(name = "Get username", skip(pool))]
pub async fn get_username(user_id: Uuid, pool: &PgPool) -> Result<String, anyhow::Error> {
    let row: (String,) = sqlx::query_as("SELECT username FROM users WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .context("Failed to perform a query to retrieve a username.")?;
    Ok(row.0)
}

#[utoipa::path(
    get,
    path = "/dashboard",
    tag = "admin",
    responses(
        (status = 200, description = "Admin dashboard HTML", content_type = "text/html"),
        (status = 303, description = "Redirect to /login if unauthenticated"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn admin_dashboard(
    Extension(UserId(user_id)): Extension<UserId>,
    State(state): State<AppState>,
) -> Result<Html<String>, AdminError> {
    let username = get_username(user_id, &state.db_pool).await?;

    Ok(Html(format!(
        r#"<!DOCTYPE html>
        <html lang="en">
        <head><title>Admin dashboard</title></head>
        <body>
            <p>Welcome {username}!</p>
            <p>Available actions:</p>
            <ol>
                <li><a href="/admin/newsletters">Send a newsletter issue</a></li>
                <li><a href="/admin/password">Change password</a></li>
                <li>
                    <form name="logoutForm" action="/admin/logout" method="post">
                        <input type="submit" value="Logout">
                    </form>
                </li>
            </ol>
        </body>
        </html>"#
    )))
}
