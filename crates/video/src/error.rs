use thiserror::Error;

#[derive(Debug, Error)]
pub enum VideoError {
    /// ffmpeg/ffprobe missing, or built without a component densify needs.
    #[error("{0}")]
    ToolMissing(String),
    /// A file densify deliberately leaves alone; the message says why.
    #[error("{0}")]
    Unsupported(String),
    #[error("ffmpeg failed: {0}")]
    Ffmpeg(String),
    #[error("could not read ffprobe output: {0}")]
    Probe(String),
    #[error("verification failed: {0}")]
    Verification(String),
    /// Stopped through a [`crate::Cancel`] token.
    #[error("cancelled")]
    Cancelled,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, VideoError>;
