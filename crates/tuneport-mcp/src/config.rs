//! Live configuration exposed to MCP tools.
//!
//! `get_limits` and `match_track` read a [`LiveConfig`] snapshot on every
//! call, so settings changes made by the app are reflected without
//! restarting the MCP server. The app owns the settings storage and calls
//! [`LiveConfig::update`] whenever its configuration changes.

use std::path::PathBuf;
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use tuneport_core::QueueConfig;

/// Snapshot of the configuration values the MCP tools read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpConfig {
    /// Confinement root for downloads; where MP3 files are saved.
    pub music_dir: PathBuf,
    /// Batches larger than this land entirely in `PendingApproval`.
    pub max_auto_batch: usize,
    /// Executor rolling-hour start cap (reported by `get_limits`).
    pub hourly_download_cap: u32,
    /// Items with a `confidence` below this floor require human approval.
    pub confidence_floor: u8,
    /// Executor parallel download count (reported by `get_limits`).
    pub concurrent_downloads: usize,
    /// Query suffix used by `match_track` (config key `match_query_suffix`).
    pub match_query_suffix: String,
}

impl McpConfig {
    /// Builds the MCP configuration view from core queue settings plus the
    /// configured match query suffix.
    pub fn from_queue_config(queue: &QueueConfig, match_query_suffix: impl Into<String>) -> Self {
        Self {
            music_dir: queue.music_dir.clone(),
            max_auto_batch: queue.max_auto_batch,
            hourly_download_cap: queue.hourly_download_cap,
            confidence_floor: queue.confidence_floor,
            concurrent_downloads: queue.concurrent_downloads,
            match_query_suffix: match_query_suffix.into(),
        }
    }
}

/// Shared, mutable configuration handle for a running MCP server.
///
/// Clones share the same value. [`LiveConfig::update`] applies a change
/// immediately; the next tool call observes it without a server restart.
#[derive(Clone, Debug)]
pub struct LiveConfig {
    inner: Arc<RwLock<McpConfig>>,
}

impl LiveConfig {
    /// Creates a shared live config with an initial snapshot.
    pub fn new(config: McpConfig) -> Self {
        Self {
            inner: Arc::new(RwLock::new(config)),
        }
    }

    /// Returns the current configuration snapshot.
    pub fn snapshot(&self) -> McpConfig {
        self.read_guard().clone()
    }

    /// Mutates the live configuration in place so subsequent tool calls see
    /// the new values.
    pub fn update(&self, update: impl FnOnce(&mut McpConfig)) {
        let mut guard = self.write_guard();
        update(&mut guard);
    }

    fn read_guard(&self) -> RwLockReadGuard<'_, McpConfig> {
        self.inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write_guard(&self) -> RwLockWriteGuard<'_, McpConfig> {
        self.inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
