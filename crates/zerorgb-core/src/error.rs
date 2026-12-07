use thiserror::Error;

/// Shared error type. Keep variants coarse; details go in the message.
#[derive(Debug, Error)]
pub enum Error {
    #[error("transport error: {0}")]
    Transport(String),
    #[error("device disconnected")]
    Disconnected,
    #[error("timeout")]
    Timeout,
    #[error("plugin error ({plugin}): {message}")]
    Plugin { plugin: String, message: String },
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
