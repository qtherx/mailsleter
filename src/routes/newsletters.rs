use anyhow::Context;
use secrecy::SecretString;
use serde::Deserialize;
use sqlx::PgPool;
use utoipa::ToSchema;

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};

use crate::{
    auth::{
        basic::{Credentials, basic_auth},
        verify_password_hash,
    },
    domain::SubscriberEmail,
    startup::AppState,
};

#[derive(thiserror::Error)]
pub enum PublishError {
    #[error("Authentication failed")]
    AuthError(#[source] anyhow::Error),
    #[error(transparent)]
    UnexpectedError(#[from] anyhow::Error),
}

impl std::fmt::Debug for PublishError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        crate::errors::error_chain_fmt(self, f)
    }
}

impl IntoResponse for PublishError {
    fn into_response(self) -> Response {
        match self {
            PublishError::AuthError(_) => {
                tracing::warn!(error.cause_chain = ?self, "Authentication failed");
                (
                    StatusCode::UNAUTHORIZED,
                    [(header::WWW_AUTHENTICATE, r#"Basic realm="publish""#)],
                )
                    .into_response()
            }
            PublishError::UnexpectedError(ref _err) => {
                tracing::error!(
                    error.cause_chain = ?self,
                    "Failed to publish newsletter issue"
                );
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal server error").into_response()
            }
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct BodyData {
    pub title: String,
    pub content: Content,
}

#[derive(Deserialize, ToSchema)]
pub struct Content {
    pub html: String,
    pub text: String,
}

#[utoipa::path(
    post,
    path = "/newsletters",
    tag = "newsletters",
    request_body(content = BodyData, content_type = "application/json"),
    responses(
        (status = 200, description = "Newsletter published"),
        (status = 500, description = "Internal server error")
    )
)]
#[tracing::instrument(
    name = "Publish a newsletter",
    skip(state, headers, body),
    fields(newsletter_title = %body.title, user_id = tracing::field::Empty)
)]
pub async fn publish_newsletter(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<BodyData>,
) -> Result<StatusCode, PublishError> {
    let credentials = basic_auth(&headers).map_err(PublishError::AuthError)?;
    let user_id = validate_credentials(credentials, &state.db_pool).await?;
    tracing::Span::current().record("user_id", tracing::field::display(&user_id));

    let subscribers = get_confirmed_subscribers(&state.db_pool)
        .await
        .context("Failed to get confirmed subscribers")?;

    for subscriber in subscribers {
        match subscriber {
            Ok(subscriber) => {
                state
                    .email_client
                    .send_email(
                        &subscriber.email,
                        &body.title,
                        &body.content.html,
                        &body.content.text,
                    )
                    .await
                    .with_context(|| {
                        format!(
                            "Failed to send newsletter issue to {}",
                            subscriber.email.as_ref()
                        )
                    })?;
            }
            Err(error) => {
                // If the DB has invalid email data, log warning but don't abort entire loop
                tracing::warn!(
                    error.cause_chain = ?error,
                    "Skipping a confirmed subscriber with an invalid stored email."
                );
            }
        }
    }

    Ok(StatusCode::OK)
}

struct ConfirmedSubscriber {
    email: SubscriberEmail,
}

#[tracing::instrument(name = "Get confirmed subscribers", skip(pool))]
async fn get_confirmed_subscribers(
    pool: &PgPool,
) -> Result<Vec<Result<ConfirmedSubscriber, anyhow::Error>>, anyhow::Error> {
    let rows = sqlx::query!(
        r#"
        SELECT email
        FROM subscriptions
        WHERE status = 'confirmed'
        "#
    )
    .fetch_all(pool)
    .await?;

    let confirmed_subscribers = rows
        .into_iter()
        .map(|r| match SubscriberEmail::parse(r.email) {
            Ok(email) => Ok(ConfirmedSubscriber { email }),
            Err(err) => Err(anyhow::anyhow!(err)),
        })
        .collect();

    Ok(confirmed_subscribers)
}

#[tracing::instrument(name = "Validate credentials", skip(credentials, pool))]
async fn validate_credentials(
    credentials: Credentials,
    pool: &PgPool,
) -> Result<uuid::Uuid, PublishError> {
    let row = sqlx::query!(
        r#"
        SELECT user_id, password_hash
        FROM users
        WHERE username = $1
        "#,
        credentials.username,
    )
    .fetch_optional(pool)
    .await
    .context("Failed to perform a query to validate auth credentials.")?
    .ok_or_else(|| PublishError::AuthError(anyhow::anyhow!("Unknown username.")))?;

    let expected_password_hash = SecretString::from(row.password_hash);
    verify_password_hash(expected_password_hash, credentials.password)
        .await
        .map_err(PublishError::AuthError)?;

    Ok(row.user_id)
}
