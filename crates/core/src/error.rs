//! The error type of the integrations.

use anyhow::anyhow;
use format_serde_error::SerdeError;

/// Why a call to an integration failed.
///
/// The API converts it to its own error type, variant by variant. Messages and debug output are the
/// same on both sides, so logs do not depend on where an error was built.
#[derive(thiserror::Error)]
pub enum IntegrationError {
    /// The request is invalid: `user_error` is shown to the user.
    #[error("Invalid input data: {user_error}")]
    InvalidInputData {
        /// What is wrong with the request.
        user_error: String,
    },
    /// The integration does not support this action.
    #[error("Unsupported action: {0}")]
    UnsupportedAction(String),
    /// The item does not exist at the provider.
    #[error("Item not found: {0}")]
    ItemNotFound(String),
    /// The user is not allowed to do this.
    #[error("Forbidden access: {0}")]
    Forbidden(String),
    /// The call failed for this item only: the synchronization can go on with the others.
    #[error("Recoverable error: {0}")]
    Recoverable(#[source] anyhow::Error),
    /// The provider rejected the refresh token for good: the user must connect again.
    #[error("OAuth2 refresh token is no longer valid (invalid_grant): {0}")]
    OAuth2InvalidGrant(String),
    /// An error of the host application, carried through the integration unchanged.
    #[error(transparent)]
    Host(anyhow::Error),
    /// Any other failure.
    #[error(transparent)]
    Unexpected(#[from] anyhow::Error),
}

impl std::fmt::Debug for IntegrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt_error_chain(self, f)
    }
}

impl IntegrationError {
    /// The error of a provider response `input` that is not the expected JSON.
    pub fn from_json_serde_error(serde_error: serde_json::Error, input: String) -> Self {
        if serde_error.to_string().starts_with("missing field") {
            Self::Unexpected(anyhow!("{serde_error}: {input}"))
        } else {
            Self::Unexpected(SerdeError::new(input, serde_error).into())
        }
    }
}

/// Writes `error`, then each of its causes on its own line.
pub fn fmt_error_chain(
    error: &impl std::error::Error,
    f: &mut std::fmt::Formatter<'_>,
) -> std::fmt::Result {
    writeln!(f, "{error}\n")?;
    let mut current = error.source();
    while let Some(cause) = current {
        writeln!(f, "Caused by:\n\t{cause}")?;
        current = cause.source();
    }
    Ok(())
}
