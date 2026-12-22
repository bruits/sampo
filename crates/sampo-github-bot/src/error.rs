use sampo_core::SampoError;

pub type Result<T> = std::result::Result<T, BotError>;

#[derive(thiserror::Error, Debug)]
pub enum VerifyError {
    #[error("missing signature header")]
    MissingHeader,
    #[error("invalid signature header")]
    InvalidHeader,
    #[error("signature mismatch")]
    Mismatch,
    #[error("internal: {0}")]
    Internal(String),
}

#[derive(thiserror::Error, Debug)]
pub enum BotError {
    #[error("{0}")]
    Config(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("JWT error: {0}")]
    Jwt(#[from] jsonwebtoken::errors::Error),
    #[error("{0}")]
    Forge(#[from] SampoError),
    #[error("the repository path in the webhook is not valid")]
    Repository,
    #[error("internal: {0}")]
    Internal(String),
}

/// What failed, as the caller of the webhook may know it, and the cause, which only the log gets.
#[derive(Debug)]
pub struct Failure {
    pub public: &'static str,
    pub cause: BotError,
}

pub fn failed<E: Into<BotError>>(public: &'static str) -> impl FnOnce(E) -> Failure {
    move |cause| Failure {
        public,
        cause: cause.into(),
    }
}
