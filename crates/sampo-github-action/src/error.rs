use sampo_core::errors::SampoError;
use thiserror::Error;

/// Canonical result type for the GitHub Action
pub type Result<T> = std::result::Result<T, ActionError>;

/// Common error type for the GitHub Action operations
#[derive(Debug, Error)]
pub enum ActionError {
    #[error("No working directory provided and GITHUB_WORKSPACE is not set")]
    NoWorkingDirectory,
    #[error("Failed to execute sampo publish: sampo publish failed: {0}")]
    Publish(SampoError),
    #[error("Sampo error: {0}")]
    Sampo(SampoError),
}

impl From<SampoError> for ActionError {
    fn from(error: SampoError) -> Self {
        match error {
            SampoError::PartialPublish { source, .. } => Self::Publish(*source),
            error @ SampoError::Publish(_) => Self::Publish(error),
            error => Self::Sampo(error),
        }
    }
}
