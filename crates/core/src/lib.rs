//! Core of densify: shared by the CLI, the server and (in part) the browser build.
//!
//! - [`kind`] identifies media by magic bytes, never by extension.
//! - [`manifest`] is the persisted, resumable record of a job.
//! - [`verify`] holds the checks every output must pass before it is marked done.
//! - [`paths`] keeps output paths inside their output directory and away from inputs.

pub mod error;
pub mod kind;
pub mod manifest;
pub mod paths;
pub mod verify;

pub use error::{Error, Result};
pub use kind::{Category, MediaKind};
pub use manifest::{Entry, EntryStatus, JobSettings, Manifest, Mode};
pub use verify::{Decision, Verification};
