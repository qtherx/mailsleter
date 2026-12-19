use anyhow::Context;
use secrecy::SecretString;
use sqlx::PgPool;
use uuid::Uuid;

use crate::auth::basic::Credentials;

#[derive(thiserror::Error, Debug)]
pub enum AuthError {
    #[error("Invalid credentials.")]
    InvalidCredentials(#[source] anyhow::Error),
    #[error(transparent)]
    UnexpectedError(#[from] anyhow::Error),
}

#[tracing::instrument(name = "Validate credentials", skip(credentials, pool))]
pub async fn validate_credentials(
    credentials: Credentials,
    pool: &PgPool,
) -> Result<Uuid, AuthError> {
    let row: Option<(Uuid, String)> =
        sqlx::query_as("SELECT user_id, password_hash FROM users WHERE username = $1")
            .bind(&credentials.username)
            .fetch_optional(pool)
            .await
            .context("Failed to perform a query to retrieve stored credentials.")?;

    let (user_id, expected_password_hash) = match row {
        Some((user_id, password_hash)) => (user_id, SecretString::from(password_hash)),
        None => {
            return Err(AuthError::InvalidCredentials(anyhow::anyhow!(
                "Unknown username."
            )));
        }
    };

    verify_password_hash(expected_password_hash, credentials.password)
        .await
        .map_err(AuthError::InvalidCredentials)?;

    Ok(user_id)
}

#[tracing::instrument(
    name = "Verify password hash",
    skip(expected_password_hash, password_candidate)
)]
pub async fn verify_password_hash(
    expected_password_hash: SecretString,
    password_candidate: SecretString,
) -> Result<(), anyhow::Error> {
    use argon2::{Argon2, PasswordHash, PasswordVerifier};
    use secrecy::ExposeSecret;

    tokio::task::spawn_blocking(move || {
        let expected_hash = PasswordHash::new(expected_password_hash.expose_secret())
            .map_err(|e| anyhow::anyhow!("Invalid password hash: {e}"))?;

        Argon2::default()
            .verify_password(
                password_candidate.expose_secret().as_bytes(),
                &expected_hash,
            )
            .map_err(|e| anyhow::anyhow!("Password verification failed: {e}"))
    })
    .await
    .context("Failed to join password verification task")?
}
