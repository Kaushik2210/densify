//! Phone media for densify: HEIC photos, iPhone Live Photos, Android Motion
//! Photos and Dolby Vision video.
//!
//! Parsing (what a file is, how a pair links up, where a Motion Photo's video
//! starts) is plain Rust and builds for wasm too. Decoding and re-encoding go
//! through the system ffmpeg and need the `native` feature (on by default).

pub mod bmff;
pub mod classify;
mod error;
pub mod estimate;
pub mod heif;
pub mod hevc;
pub mod live;
pub mod motion;
pub mod quicktime;
mod xmpscan;

#[cfg(feature = "native")]
mod ffmpeg;
#[cfg(feature = "native")]
pub mod heic;
#[cfg(feature = "native")]
pub mod live_job;
#[cfg(feature = "native")]
pub mod motion_job;
#[cfg(feature = "testkit")]
pub mod testkit;
#[cfg(feature = "native")]
pub mod video;

pub use error::{PhoneError, Result};
