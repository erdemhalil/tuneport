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
pub mod queue;
pub mod spotify;
pub mod store;
pub mod youtube;

pub use error::{Error, Result};
pub use filename::{build_mp3_filename, extract_featured_artists, sanitize_track_filename};
pub use model::{
    ApprovalReason, Collection, CollectionKind, CollectionPage, DownloadJob, Initiator, JobFilter,
    JobState, JobStateKind, LIKED_SONGS_COLLECTION_ID, LIKED_SONGS_NAME, ProposalOutcome,
    ProposedItem, Track, TrackPage,
};
pub use queue::{
    CONFINEMENT_FAILURE_REASON, DEFAULT_CONCURRENT_DOWNLOADS, DEFAULT_CONFIDENCE_FLOOR,
    DEFAULT_HOURLY_DOWNLOAD_CAP, DEFAULT_MAX_AUTO_BATCH, Queue, QueueConfig, QueueFacade,
    confine_destination, destination_for_job,
};
pub use store::Store;
