use axum::response::{IntoResponse, Redirect};
use tower_sessions::Session;

use crate::routes::admin::AdminError;

#[utoipa::path(
    post,
    path = "/logout",
    tag = "admin",
    responses(
        (status = 303, description = "Logged out; redirects to /login"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn logout(session: Session) -> Result<impl IntoResponse, AdminError> {
    session.flush().await.map_err(|e| anyhow::anyhow!(e))?;
    session
        .insert("flash", "You have successfully logged out.")
        .await
        .map_err(|e| anyhow::anyhow!(e))?;
    Ok(Redirect::to("/login"))
}
