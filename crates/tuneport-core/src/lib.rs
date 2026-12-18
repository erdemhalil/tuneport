//! Core domain library for Tuneport.
//!
//! Domain modules (Spotify, YouTube, matching, filename, queue, store,
//! config) will live here. This crate owns no runtime; the app creates the
//! Tokio runtime and calls into the core asynchronously. Logging goes
//! through `tracing`; the app configures the subscriber once.

mod error;
mod filename;

pub use error::{Error, Result};
pub use filename::{build_mp3_filename, extract_featured_artists, sanitize_track_filename};
