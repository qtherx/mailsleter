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
    let row = sqlx::query!(
        "SELECT user_id, password_hash FROM users WHERE username = $1",
        &credentials.username
    )
    .fetch_optional(pool)
    .await
    .context("Failed to perform a query to retrieve stored credentials.")?;

    let (user_id, expected_password_hash) = match row {
        Some(row) => (row.user_id, SecretString::from(row.password_hash)),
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

#[tracing::instrument(name = "Change password", skip(password, pool))]
pub async fn change_password(
    user_id: Uuid,
    password: SecretString,
    pool: &PgPool,
) -> Result<(), anyhow::Error> {
    use argon2::{Argon2, PasswordHasher};
    use secrecy::ExposeSecret;

    let password_hash = tokio::task::spawn_blocking(move || {
        Argon2::default()
            .hash_password(password.expose_secret().as_bytes())
            .map(|h| h.to_string())
            .map_err(|e| anyhow::anyhow!("Failed to hash password: {e}"))
    })
    .await
    .context("Failed to join password hashing task")??;

    sqlx::query!(
        "UPDATE users SET password_hash = $1 WHERE user_id = $2",
        password_hash,
        user_id
    )
    .execute(pool)
    .await
    .context("Failed to change user's password in the database.")?;

    Ok(())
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
