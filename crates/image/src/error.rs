/// Why an image could not be compressed.
#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    /// The input is valid but this path can't handle it safely; the original should
    /// be kept with this explanation.
    #[error("{0}")]
    Unsupported(String),
    #[error("could not decode input: {0}")]
    Decode(String),
    #[error("JPEG XL encoder failed: {0}")]
    Encode(String),
    #[error("could not decode JPEG XL output: {0}")]
    DecodeOutput(String),
    /// The output did not reproduce the input. Never shipped.
    #[error("verification failed: {0}")]
    Verification(String),
}

pub type Result<T> = std::result::Result<T, ImageError>;
