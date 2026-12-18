//! Core domain library for Tuneport.
//!
//! Domain modules (Spotify, YouTube, matching, filename, queue, store,
//! config) will live here. This crate owns no runtime; the app creates the
//! Tokio runtime and calls into the core asynchronously. Logging goes
//! through `tracing`; the app configures the subscriber once.

#![forbid(unsafe_code)]

mod error;
mod filename;
pub mod model;
pub mod spotify;
pub mod youtube;

pub use error::{Error, Result};
pub use filename::{build_mp3_filename, extract_featured_artists, sanitize_track_filename};
pub use model::{
    Collection, CollectionKind, CollectionPage, LIKED_SONGS_COLLECTION_ID, LIKED_SONGS_NAME, Track,
    TrackPage,
};
