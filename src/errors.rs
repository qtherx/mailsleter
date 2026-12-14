use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};

// Generic AppError pattern

pub struct AppError(anyhow::Error);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        tracing::error!(
            error.cause_chain = ?self.0,
            "Internal Server Error"
        );
        (StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong").into_response()
    }
}

impl<E> From<E> for AppError
where
    E: Into<anyhow::Error>,
{
    fn from(err: E) -> Self {
        Self(err.into())
    }
}

// Specific thiserror errors

#[derive(thiserror::Error)]
pub enum SubscribeError {
    #[error("{0}")]
    ValidationError(String),
    #[error(transparent)]
    UnexpectedError(#[from] anyhow::Error),
}

impl std::fmt::Debug for SubscribeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        error_chain_fmt(self, f)
    }
}

impl IntoResponse for SubscribeError {
    fn into_response(self) -> Response {
        match self {
            SubscribeError::ValidationError(msg) => {
                tracing::warn!(%msg, "Validation error occured");
                (StatusCode::BAD_REQUEST, msg).into_response()
            }
            SubscribeError::UnexpectedError(ref _error) => {
                tracing::error!(error.cause_chain = ?self, "Unexpected error occured while processing subscription request");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unexpected error occured. Please try again later.",
                )
                    .into_response()
            }
        }
    }
}

// Utilities

pub fn error_chain_fmt(
    e: &impl std::error::Error,
    f: &mut std::fmt::Formatter<'_>,
) -> std::fmt::Result {
    writeln!(f, "{}\n", e)?;
    let mut current = e.source();
    while let Some(cause) = current {
        writeln!(f, "Caused by:\n\t{}", cause)?;
        current = cause.source();
    }

    Ok(())
}
