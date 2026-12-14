//! Image compression for densify: JPEG XL encode/decode and SSIMULACRA2 scoring.
//!
//! This crate must stay compatible with `wasm32-unknown-unknown`: no threads,
//! no filesystem, no native libraries. Implemented in milestone 2.
