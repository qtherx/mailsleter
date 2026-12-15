use anyhow::Context;
use secrecy::SecretString;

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
