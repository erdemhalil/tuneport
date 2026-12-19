//! Core domain library for Tuneport.
//!
//! Domain modules (Spotify, YouTube, matching, filename, queue, store,
//! config) will live here. This crate owns no runtime; the app creates the
//! Tokio runtime and calls into the core asynchronously. Logging goes
//! through `tracing`; the app configures the subscriber once.

#![forbid(unsafe_code)]

pub mod config;
mod error;
pub mod executor;
mod filename;
pub mod matching;
pub mod model;
pub mod queue;
pub mod spotify;
pub mod store;
pub mod youtube;

pub use config::Config;
pub use error::{Error, Result};
pub use executor::{Downloader, Executor, ExecutorStatus, ProgressCallback, ProgressEvent};
pub use filename::{build_mp3_filename, extract_featured_artists, sanitize_track_filename};
pub use matching::{
    AutoMatchDecision, AutoMatchResult, DEFAULT_MATCH_QUERY_SUFFIX, DEFAULT_MATCH_SEARCH_LIMIT,
    MatchOptions, auto_match_track, build_match_query, classify_auto_match, duration_confidence,
    is_youtube_content_clean, is_youtube_content_explicit, match_track, rank_candidates,
    score_search_results,
};
pub use model::{
    ApprovalReason, Collection, CollectionKind, CollectionPage, DownloadJob, Initiator, JobFilter,
    JobState, JobStateKind, LIKED_SONGS_COLLECTION_ID, LIKED_SONGS_NAME, MatchCandidate,
    ProposalOutcome, ProposedItem, Track, TrackPage,
};
pub use queue::{
    CONFINEMENT_FAILURE_REASON, DEFAULT_CONCURRENT_DOWNLOADS, DEFAULT_CONFIDENCE_FLOOR,
    DEFAULT_HOURLY_DOWNLOAD_CAP, DEFAULT_MAX_AUTO_BATCH, Queue, QueueConfig, QueueFacade,
    confine_destination, destination_for_job,
};
pub use store::Store;
pub use youtube::BinaryStatus;
