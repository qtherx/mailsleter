use axum::{
    Form,
    extract::{Extension, State},
    response::{Html, IntoResponse, Redirect},
};
use secrecy::{ExposeSecret, SecretString};
use tower_sessions::Session;

use crate::AppState;
use crate::auth::{AuthError, Credentials, UserId, validate_credentials};
use crate::routes::admin::{AdminError, get_username};

#[derive(serde::Deserialize, utoipa::ToSchema)]
pub struct ChangePasswordFormData {
    #[schema(value_type = String)]
    pub current_password: SecretString,
    #[schema(value_type = String)]
    pub new_password: SecretString,
    #[schema(value_type = String)]
    pub new_password_check: SecretString,
}

#[utoipa::path(
    get,
    path = "/password",
    tag = "admin",
    responses(
        (status = 200, description = "Change password HTML form", content_type = "text/html"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn change_password_form(session: Session) -> Result<Html<String>, AdminError> {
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
<head><title>Change Password</title></head>
<body>
    {error_html}
    <form action="/admin/password" method="post">
        <label>Current password <input type="password" name="current_password" placeholder="Enter current password"></label><br>
        <label>New password <input type="password" name="new_password" placeholder="Enter new password"></label><br>
        <label>Confirm new password <input type="password" name="new_password_check" placeholder="Type the new password again"></label><br>
        <button type="submit">Change password</button>
    </form>
    <p><a href="/admin/dashboard">&lt;- Back</a></p>
</body>
</html>"#
    )))
}

#[utoipa::path(
    post,
    path = "/password",
    tag = "admin",
    request_body(content = ChangePasswordFormData, content_type = "application/x-www-form-urlencoded"),
    responses(
        (status = 303, description = "Redirects to /admin/password"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn change_password(
    Extension(UserId(user_id)): Extension<UserId>,
    State(state): State<AppState>,
    session: Session,
    Form(form): Form<ChangePasswordFormData>,
) -> Result<impl IntoResponse, AdminError> {
    if form.new_password.expose_secret() != form.new_password_check.expose_secret() {
        session
            .insert(
                "flash",
                "You entered two different new passwords - the field values must match.",
            )
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        return Ok(Redirect::to("/admin/password"));
    }

    let username = get_username(user_id, &state.db_pool).await?;
    let credentials = Credentials {
        username,
        password: form.current_password,
    };

    if let Err(e) = validate_credentials(credentials, &state.db_pool).await {
        return match e {
            AuthError::InvalidCredentials(_) => {
                session
                    .insert("flash", "The current password is incorrect.")
                    .await
                    .map_err(|e| anyhow::anyhow!(e))?;
                Ok(Redirect::to("/admin/password"))
            }
            AuthError::UnexpectedError(e) => Err(AdminError::UnexpectedError(e)),
        };
    }

    crate::auth::change_password(user_id, form.new_password, &state.db_pool).await?;
    session
        .insert("flash", "Your password has been changed.")
        .await
        .map_err(|e| anyhow::anyhow!(e))?;
    Ok(Redirect::to("/admin/password"))
}
