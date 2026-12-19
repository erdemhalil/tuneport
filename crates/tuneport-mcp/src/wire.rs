//! Tool input/output shapes and agent-facing tool descriptions.
//!
//! Input schemas derive from `schemars` (through rmcp) so the JSON Schema
//! advertised by `tools/list` stays in lockstep with deserialization. Shared
//! result types (`Track`, `TrackPage`, `Collection`, `MatchCandidate`,
//! `DownloadJob`, `ProposedItem`, `ProposalOutcome`) come from
//! `tuneport-core`, so MCP, UI, and persistence agree on their JSON shapes.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tuneport_core::{DownloadJob, ProposalOutcome, ProposedItem, TrackPage};

/// Read-only tools collection: every tool description states its side
/// effects (or absence), its limits, and that approvals are human-only.
pub(crate) const GET_LIMITS_DESCRIPTION: &str = "Read-only: report the live Tuneport limits and current queue depth. \
No inputs and no limits. No side effects and no writes. Returns {music_dir, max_auto_batch, hourly_download_cap, \
confidence_floor, concurrent_downloads, queue_depth}. music_dir is the folder where downloaded MP3 files are saved; \
queue_depth counts non-terminal jobs (pending_approval + queued + active). Values reflect the app's live \
configuration without restarting the server. Call this before queueing to stay within the documented limits and \
to tell the user where files will land. Approvals are human-only: agents cannot approve or reject jobs.";

pub(crate) const LIST_COLLECTIONS_DESCRIPTION: &str = "Read-only: list all Spotify collections in the connected \
user's library as [Collection]. No inputs and no result limit (all playlist pages are fetched). No side effects \
and no writes. Liked Songs (id \"liked_songs\", kind \"liked_songs\") always appears first exactly once, followed \
by every playlist across all pages (the tool fetches all pages and deduplicates Liked Songs). Requires Spotify to \
be connected in the Tuneport app; otherwise returns a reconnect error. Use a collection id with list_tracks. \
Approvals are human-only: agents cannot approve or reject jobs.";

pub(crate) const LIST_TRACKS_DESCRIPTION: &str = "Read-only: list one page of tracks in a Spotify collection as \
{tracks: [Track], total, limit, offset}. No side effects and no writes. Input: collection_id (\"liked_songs\" \
or a playlist id from list_collections), limit (1..=50, required; values above 50 are rejected), offset \
(zero-based, >= 0, required). Requires Spotify to be connected in the Tuneport app; otherwise returns a \
reconnect error. Listing does not queue anything; queuing uses queue_downloads and flagged batches need human \
approval. Approvals are human-only: agents cannot approve or reject jobs.";

pub(crate) const MATCH_TRACK_DESCRIPTION: &str = "Read-only: search YouTube for one track and return \
[MatchCandidate] ranked by duration confidence (highest first, 0..=100, ties keep YouTube relevance order). No \
side effects and no writes. Input: track {name, artists, duration_ms} and limit (1..=15, required; values above \
15 are rejected). The query is built by the shared core matcher from artists[0], the track name, and the \
configured match_query_suffix. Each candidate includes a set confidence and explicit/clean flags. Does not \
queue or download anything. Requires YouTube/yt-dlp to be ready in the Tuneport app. Approvals are human-only: \
agents cannot approve or reject jobs.";

pub(crate) const SEARCH_YOUTUBE_DESCRIPTION: &str = "Read-only: run a raw YouTube search and return up to limit \
[MatchCandidate] results in relevance order with explicit/clean flags. No side effects and no writes. Input: \
query (non-blank) and limit (1..=15, required; values above 15 are rejected). confidence is always null because \
there is no reference duration; use match_track when you need duration confidence. Does not queue or download \
anything. Requires YouTube/yt-dlp to be ready in the Tuneport app. Approvals are human-only: agents cannot \
approve or reject jobs.";

pub(crate) const QUEUE_DOWNLOADS_DESCRIPTION: &str = "WRITE — the only write tool in Tuneport MCP: propose \
download items to the queue as an agent-initiated batch (Initiator::Agent) via QueueFacade::propose. Returns \
{outcomes: [ProposalOutcome]} with one outcome per item: {\"outcome\":\"queued\",\"job_id\"}, \
{\"outcome\":\"completed\",\"job_id\",\"output_path\"} (dedupe hit under music_dir), or \
{\"outcome\":\"pending_approval\",\"job_id\",\"reason\":\"batch_over_limit\"|\"confidence_below_floor\"}. All \
queue guardrails apply unchanged: a batch larger than max_auto_batch (from get_limits) lands entirely in \
pending_approval with batch_over_limit; an item with confidence below confidence_floor lands in pending_approval \
with confidence_below_floor; duplicate video_ids return the existing job. Input: items (array of ProposedItem: \
video_id, track_name, artist_name, all_artists, use_artist_in_filename, optional confidence 0..=100) and \
optional note (recorded in the audit log). Approvals are human-only: agents cannot approve or reject jobs — \
tell the user to review pending items in the Tuneport app's Jobs panel, and use job_ids to verify status with \
job_status.";

pub(crate) const JOB_STATUS_DESCRIPTION: &str = "Read-only: return current states for download jobs as \
[DownloadJob]. No side effects and no writes. Inputs: provide exactly one of job_ids (array of job id strings \
from queue_downloads or the UI; no cap on the number of ids) or all: true (returns every stored job in creation \
order); both, neither, or all: false are rejected with an error, and unknown job ids produce an error listing the \
missing ids. Each job includes id, video_id, track_name, artist_name, all_artists, use_artist_in_filename, \
filename, requested_by (human|agent), progress (0..=100), created_at/updated_at, and state \
(pending_approval|queued|active|completed with output_path|failed with reason|rejected with reason). Paths are \
confined to music_dir. Approvals are human-only: agents cannot approve, reject, or mutate jobs; telling the user \
which pending job_ids need review is the only path.";

/// Request for `list_tracks`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub(crate) struct ListTracksRequest {
    /// Collection id: `"liked_songs"` for Liked Songs or a playlist id from `list_collections`.
    pub collection_id: String,
    /// Maximum number of tracks to return (1..=50).
    #[schemars(range(min = 1, max = 50))]
    pub limit: u32,
    /// Zero-based offset into the collection (>= 0).
    pub offset: u64,
}

/// Track fields accepted by `match_track`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub(crate) struct MatchTrackInput {
    /// Track title (non-blank).
    pub name: String,
    /// All artist names; `artists[0]` is the primary artist used in the match query.
    pub artists: Vec<String>,
    /// Track duration in milliseconds.
    pub duration_ms: u64,
}

/// Request for `match_track`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub(crate) struct MatchTrackRequest {
    /// Track to match against YouTube candidates.
    pub track: MatchTrackInput,
    /// Maximum number of candidates (1..=15).
    #[schemars(range(min = 1, max = 15))]
    pub limit: u32,
}

/// Request for `search_youtube`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub(crate) struct SearchYoutubeRequest {
    /// Search query text (non-blank).
    pub query: String,
    /// Maximum number of results (1..=15).
    #[schemars(range(min = 1, max = 15))]
    pub limit: u32,
}

/// Request for `queue_downloads`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub(crate) struct QueueDownloadsRequest {
    /// Proposed items; each goes through the core queue grader unchanged.
    pub items: Vec<ProposedItem>,
    /// Optional free-text note recorded in the audit log with this proposal.
    #[serde(default)]
    pub note: Option<String>,
}

/// Request for `job_status`; provide exactly one of `job_ids` or `all: true`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub(crate) struct JobStatusRequest {
    /// Job ids to look up (from `queue_downloads` outcomes or the app UI).
    #[serde(default)]
    pub job_ids: Option<Vec<String>>,
    /// Set to `true` to return every job; mutually exclusive with `job_ids`.
    #[serde(default)]
    pub all: Option<bool>,
}

/// Result of `get_limits`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct LimitsResponse {
    /// Confinement root where downloaded MP3 files are saved.
    pub music_dir: String,
    /// Maximum batch size accepted automatically; larger batches require human approval.
    pub max_auto_batch: usize,
    /// Executor rolling-hour download start cap.
    pub hourly_download_cap: u32,
    /// Confidence (0..=100) below which a proposed item requires human approval.
    pub confidence_floor: u8,
    /// Number of downloads the executor runs in parallel.
    pub concurrent_downloads: usize,
    /// Non-terminal jobs currently tracked (pending_approval + queued + active).
    pub queue_depth: usize,
}

/// Result of `queue_downloads`; one outcome per proposed item, in input order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct ProposalOutcomesResponse {
    /// Outcome for each proposed item, in request order.
    pub outcomes: Vec<ProposalOutcome>,
}

/// Output type of `list_tracks` (shared core `TrackPage`, preserving the M2
/// pagination echo alongside `tracks` and `total`).
pub(crate) type ListTracksResponse = TrackPage;

/// Output type of `job_status`.
pub(crate) type JobStatusResponse = Vec<DownloadJob>;
