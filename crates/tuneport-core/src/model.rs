//! Shared domain types used across core, MCP, UI, and persistence.
//!
//! Track and collection shapes follow `specs/01-architecture.md`'s starting
//! point with the M2 spec's mapping rules (`specs/04-spotify.md`, parity P7).

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The virtual collection id for Spotify's Liked Songs (parity P7).
pub const LIKED_SONGS_COLLECTION_ID: &str = "liked_songs";

/// The display name of the virtual Liked Songs collection (parity P7).
pub const LIKED_SONGS_NAME: &str = "Liked Songs";

/// A Spotify track, normalized across Liked Songs and playlists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub artists: Vec<String>,
    pub album_name: Option<String>,
    pub album_art: Option<String>,
    pub duration_ms: u64,
    pub explicit: bool,
}

/// One YouTube candidate for a track.
///
/// `confidence` is `Some(0..=100)` only after the candidate was scored
/// against a reference track duration (the match flow); raw search results
/// leave it `None` and UI/MCP render it as "n/a". `explicit` and `clean` are
/// independent keyword-heuristic flags computed from title/channel (parity
/// P6).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MatchCandidate {
    pub video_id: String,
    pub title: String,
    pub channel: Option<String>,
    pub duration_secs: Option<u64>,
    pub confidence: Option<u8>,
    pub explicit: bool,
    pub clean: bool,
    pub thumbnail: Option<String>,
}

/// The kind of a browsable Spotify collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CollectionKind {
    LikedSongs,
    Playlist,
}

/// A browsable collection. Liked Songs is the virtual collection with id
/// [`LIKED_SONGS_COLLECTION_ID`] and always appears first (parity P7).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Collection {
    pub id: String,
    pub kind: CollectionKind,
    pub name: String,
    pub owner: Option<String>,
    pub art: Option<String>,
    pub track_count: u64,
}

/// One page of tracks returned by a Spotify library tracks endpoint.
///
/// `total`, `limit`, and `offset` are the values Spotify reported in the
/// response; `tracks` preserves Spotify's item order after skipping entries
/// that have no playable track (null/local/episode entries).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrackPage {
    pub tracks: Vec<Track>,
    pub total: u64,
    pub limit: u32,
    pub offset: u64,
}

/// One page of collections: Liked Songs prepended to a page of playlists.
///
/// `limit` and `offset` are the Spotify playlist-page values echoed by the
/// `/v1/me/playlists` response; `total` counts the virtual Liked Songs
/// collection plus all playlists (parity with the TS app).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CollectionPage {
    pub collections: Vec<Collection>,
    pub total: u64,
    pub limit: u32,
    pub offset: u64,
}

/// An item offered to [`crate::Queue::propose`] (spec `05-queue.md`).
///
/// Paths are never supplied by callers: the queue derives the planned
/// filename from these fields (parity P3) and confines it to the configured
/// music directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProposedItem {
    /// YouTube video id chosen for the download (11-character id).
    pub video_id: String,
    /// Track title used for the MP3 filename and audit record.
    pub track_name: String,
    /// Primary artist name used for the MP3 filename.
    pub artist_name: String,
    /// All credited artist names used for the MP3 filename.
    pub all_artists: Vec<String>,
    /// Whether the sanitized artist list is prefixed to the filename (P3).
    pub use_artist_in_filename: bool,
    /// Duration confidence (0..=100) from the match flow when scored; `None`
    /// bypasses the confidence floor (`specs/05-queue.md`, gate 3).
    #[schemars(range(min = 0, max = 100))]
    pub confidence: Option<u8>,
}

/// Who initiated a proposal or approval action, recorded in the audit log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Initiator {
    Human,
    Agent,
}

impl Initiator {
    /// Stable lowercase identifier stored in SQLite and the audit log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Agent => "agent",
        }
    }
}

impl fmt::Display for Initiator {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for Initiator {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "human" => Ok(Self::Human),
            "agent" => Ok(Self::Agent),
            other => Err(format!("unknown initiator {other:?}")),
        }
    }
}

/// Why a proposed job needs human approval (`specs/05-queue.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalReason {
    BatchOverLimit,
    ConfidenceBelowFloor,
}

impl ApprovalReason {
    /// Stable lowercase identifier stored in `jobs.reason` and the audit log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BatchOverLimit => "batch_over_limit",
            Self::ConfidenceBelowFloor => "confidence_below_floor",
        }
    }
}

impl fmt::Display for ApprovalReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for ApprovalReason {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "batch_over_limit" => Ok(Self::BatchOverLimit),
            "confidence_below_floor" => Ok(Self::ConfidenceBelowFloor),
            other => Err(format!("unknown approval reason {other:?}")),
        }
    }
}

/// Lifecycle state of a [`DownloadJob`].
///
/// The JSON representation is internally tagged by `state` and matches the
/// `jobs` table's `state`/`output_path`/`reason` columns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JobState {
    PendingApproval,
    Queued,
    Active,
    Completed { output_path: String },
    Failed { reason: String },
    Rejected { reason: String },
}

/// Payload-free view of a job state, used for filtering and DB state text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobStateKind {
    PendingApproval,
    Queued,
    Active,
    Completed,
    Failed,
    Rejected,
}

impl JobStateKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PendingApproval => "pending_approval",
            Self::Queued => "queued",
            Self::Active => "active",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
        }
    }
}

impl From<&JobState> for JobStateKind {
    fn from(state: &JobState) -> Self {
        match state {
            JobState::PendingApproval => Self::PendingApproval,
            JobState::Queued => Self::Queued,
            JobState::Active => Self::Active,
            JobState::Completed { .. } => Self::Completed,
            JobState::Failed { .. } => Self::Failed,
            JobState::Rejected { .. } => Self::Rejected,
        }
    }
}

impl FromStr for JobStateKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "pending_approval" => Ok(Self::PendingApproval),
            "queued" => Ok(Self::Queued),
            "active" => Ok(Self::Active),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "rejected" => Ok(Self::Rejected),
            other => Err(format!("unknown job state {other:?}")),
        }
    }
}

/// One download job (`specs/05-queue.md`).
///
/// `filename` is the planned output filename (relative to `music_dir`),
/// computed once by the queue from the P3 rules + collision suffix so
/// dedupe, collision handling, and the M3b executor all use the same name.
/// The state payload (`output_path` or `reason`) is flattened into the JSON
/// object alongside the other fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DownloadJob {
    pub id: String,
    pub video_id: String,
    pub track_name: String,
    pub artist_name: String,
    pub all_artists: Vec<String>,
    pub use_artist_in_filename: bool,
    /// Planned filename relative to the music directory; contains no path
    /// separators. Callers never supply this.
    pub filename: String,
    pub requested_by: Initiator,
    /// Proposal note supplied to [`crate::Queue::propose`]; surfaced in the
    /// UI approval inbox alongside the initiator (`specs/07-ui.md`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Approval gate reason while the job is `PendingApproval`; cleared when
    /// the job leaves `PendingApproval`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_reason: Option<ApprovalReason>,
    #[serde(flatten)]
    pub state: JobState,
    /// Always `0` unless the state is [`JobState::Active`].
    pub progress: u8,
    /// RFC 3339 UTC timestamp.
    pub created_at: String,
    /// RFC 3339 UTC timestamp.
    pub updated_at: String,
}

/// Result of one item in a [`crate::Queue::propose`] batch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ProposalOutcome {
    /// Newly queued, or the existing `Queued`/`Active` job for the same
    /// `video_id`.
    Queued { job_id: String },
    /// Dedupe hit against a `Completed` job whose output file still exists.
    Completed { job_id: String, output_path: String },
    /// Newly pending approval, or the existing `PendingApproval` job for the
    /// same `video_id`.
    PendingApproval {
        job_id: String,
        reason: ApprovalReason,
    },
}

/// Query filter for [`crate::Queue::list`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum JobFilter {
    #[default]
    All,
    Id(String),
    State(JobStateKind),
    Initiator(Initiator),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_job_json_matches_state_columns() {
        let job = DownloadJob {
            id: "job-1".to_owned(),
            video_id: "jNQXAC9IVRw".to_owned(),
            track_name: "Song".to_owned(),
            artist_name: "Artist".to_owned(),
            all_artists: vec!["Artist".to_owned()],
            use_artist_in_filename: true,
            filename: "Artist - Song.mp3".to_owned(),
            requested_by: Initiator::Agent,
            note: None,
            approval_reason: None,
            state: JobState::Completed {
                output_path: "/music/Artist - Song.mp3".to_owned(),
            },
            progress: 0,
            created_at: "2026-12-19T00:00:00.000Z".to_owned(),
            updated_at: "2026-12-19T00:00:01.000Z".to_owned(),
        };

        let value = serde_json::to_value(&job).expect("serialize job");
        assert_eq!(value["state"], "completed");
        assert_eq!(value["output_path"], "/music/Artist - Song.mp3");
        assert_eq!(value["requested_by"], "agent");
        assert!(value.get("reason").is_none());
        assert!(value.get("note").is_none());
        assert!(value.get("approval_reason").is_none());

        let round_trip: DownloadJob = serde_json::from_value(value).expect("deserialize job");
        assert_eq!(round_trip, job);

        // Older JSON without the additive approval fields still deserializes.
        let legacy = serde_json::json!({
            "id": "job-1",
            "video_id": "jNQXAC9IVRw",
            "track_name": "Song",
            "artist_name": "Artist",
            "all_artists": ["Artist"],
            "use_artist_in_filename": true,
            "filename": "Artist - Song.mp3",
            "requested_by": "agent",
            "state": "queued",
            "progress": 0,
            "created_at": "2026-12-19T00:00:00.000Z",
            "updated_at": "2026-12-19T00:00:01.000Z"
        });
        let legacy_job: DownloadJob =
            serde_json::from_value(legacy).expect("legacy job JSON deserializes");
        assert_eq!(legacy_job.note, None);
        assert_eq!(legacy_job.approval_reason, None);
    }

    #[test]
    fn download_job_json_includes_note_and_approval_reason_when_present() {
        let job = DownloadJob {
            id: "job-2".to_owned(),
            video_id: "jNQXAC9IVRw".to_owned(),
            track_name: "Song".to_owned(),
            artist_name: "Artist".to_owned(),
            all_artists: vec!["Artist".to_owned()],
            use_artist_in_filename: true,
            filename: "Artist - Song.mp3".to_owned(),
            requested_by: Initiator::Agent,
            note: Some("agent picked this".to_owned()),
            approval_reason: Some(ApprovalReason::ConfidenceBelowFloor),
            state: JobState::PendingApproval,
            progress: 0,
            created_at: "2026-12-19T00:00:00.000Z".to_owned(),
            updated_at: "2026-12-19T00:00:01.000Z".to_owned(),
        };

        let value = serde_json::to_value(&job).expect("serialize pending job");
        assert_eq!(value["state"], "pending_approval");
        assert_eq!(value["requested_by"], "agent");
        assert_eq!(value["note"], "agent picked this");
        assert_eq!(value["approval_reason"], "confidence_below_floor");

        let round_trip: DownloadJob =
            serde_json::from_value(value).expect("deserialize pending job");
        assert_eq!(round_trip, job);
    }

    #[test]
    fn proposal_outcome_and_state_kind_json_are_snake_case() {
        let outcome = ProposalOutcome::PendingApproval {
            job_id: "job-1".to_owned(),
            reason: ApprovalReason::ConfidenceBelowFloor,
        };
        let value = serde_json::to_value(&outcome).expect("serialize outcome");
        assert_eq!(value["outcome"], "pending_approval");
        assert_eq!(value["reason"], "confidence_below_floor");
        assert_eq!(
            serde_json::from_value::<ProposalOutcome>(value).expect("round-trip outcome"),
            outcome
        );

        assert_eq!(JobStateKind::from(&JobState::Queued).as_str(), "queued");
        assert_eq!(
            "batch_over_limit"
                .parse::<ApprovalReason>()
                .expect("parse reason"),
            ApprovalReason::BatchOverLimit
        );
        assert_eq!(
            "agent".parse::<Initiator>().expect("parse initiator"),
            Initiator::Agent
        );
    }
}
