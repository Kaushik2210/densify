use thiserror::Error;

#[derive(Debug, Error)]
pub enum PhoneError {
    /// The file isn't what it claims to be, or is damaged.
    #[error("malformed file: {0}")]
    Malformed(String),
    /// Valid, but something densify doesn't handle; the reason says what.
    #[error("{0}")]
    Unsupported(String),
    /// An output failed a check; the original must be kept.
    #[error("verification failed: {0}")]
    Verification(String),
    #[error(transparent)]
    Image(#[from] densify_image::ImageError),
    #[cfg(feature = "native")]
    #[error(transparent)]
    Video(#[from] densify_video::VideoError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, PhoneError>;

pub(crate) fn malformed(what: impl Into<String>) -> PhoneError {
    PhoneError::Malformed(what.into())
}
