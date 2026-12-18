//! Core domain library for Tuneport.
//!
//! Domain modules (Spotify, YouTube, matching, filename, queue, store,
//! config) will live here. This crate owns no runtime; the app creates the
//! Tokio runtime and calls into the core asynchronously. Logging goes
//! through `tracing`; the app configures the subscriber once.

mod error;

pub use error::{Error, Result};
