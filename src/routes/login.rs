use axum::{
    Form,
    extract::State,
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
};
use secrecy::SecretString;
use tower_sessions::Session;

use crate::AppState;
use crate::auth::{AuthError, Credentials, validate_credentials};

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
    get,
    path = "/login",
    tag = "auth",
    responses(
        (status = 200, description = "Login HTML form", content_type = "text/html"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn login_form(session: Session) -> Result<Html<String>, LoginError> {
    let error_html = match session
        .remove::<String>("flash")
        .await
        .map_err(|e| anyhow::anyhow!(e))?
    {
        Some(msg) => format!("<p><i>{msg}</i></p>"),
        None => String::new(),
    };

    Ok(Html(format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head><title>Login</title></head>
<body>
    {error_html}
    <form action="/login" method="post">
        <label>Username <input type="text" name="username" placeholder="Enter Username"></label>
        <label>Password <input type="password" name="password" placeholder="Enter Password"></label>
        <button type="submit">Login</button>
    </form>
</body>
</html>"#
    )))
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
