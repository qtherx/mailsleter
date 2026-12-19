use axum::{
    Form,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use secrecy::SecretString;
use tower_sessions::Session;

use crate::auth::{AuthError, Credentials, validate_credentials};
use crate::startup::AppState;

#[derive(serde::Deserialize, utoipa::ToSchema)]
pub struct LoginFormData {
    pub username: String,
    #[schema(value_type = String)]
    pub password: SecretString,
}

#[derive(thiserror::Error, Debug)]
pub enum LoginError {
    #[error(transparent)]
    UnexpectedError(#[from] anyhow::Error),
}

impl IntoResponse for LoginError {
    fn into_response(self) -> Response {
        (StatusCode::INTERNAL_SERVER_ERROR, "Internal server error").into_response()
    }
}

#[utoipa::path(
    post,
    path = "/login",
    tag = "auth",
    request_body(content = LoginFormData, content_type = "application/x-www-form-urlencoded"),
    responses(
        (status = 303, description = "Redirect to /admin/dashboard on success or /login on failure"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn login(
    State(state): State<AppState>,
    session: Session,
    Form(form): Form<LoginFormData>,
) -> Result<impl IntoResponse, LoginError> {
    let credentials = Credentials {
        username: form.username,
        password: form.password,
    };

    match validate_credentials(credentials, &state.db_pool).await {
        Ok(user_id) => {
            // Prevent session fixation attack: cycle session key
            session.cycle_id().await.map_err(|e| anyhow::anyhow!(e))?;
            session
                .insert("user_id", user_id)
                .await
                .map_err(|e| anyhow::anyhow!(e))?;
            Ok(Redirect::to("/admin/dashboard"))
        }
        Err(e) => {
            let error_msg = match e {
                AuthError::InvalidCredentials(_) => "Authentication failed",
                AuthError::UnexpectedError(_) => "Internal error",
            };
            // Set flash message for display on GET /login
            session
                .insert("flash", error_msg)
                .await
                .map_err(|e| anyhow::anyhow!(e))?;
            Ok(Redirect::to("/login"))
        }
    }
}
