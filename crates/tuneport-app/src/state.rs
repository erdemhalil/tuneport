//! UI state model (`specs/07-ui.md` "State model").
//!
//! One `AppState` lives on the UI thread. Views are pure functions of it;
//! handlers queue mutations and commands; `poll` applies events published by
//! the background task. The struct holds only presentation data, editable
//! drafts, and the backend channel handle — no queue gates, matching,
//! filename, or confidence math lives in this crate.
//!
//! Divergence from the "watch + oneshot" guidance: the UI thread faces the
//! backend through one unbounded `mpsc` event stream and one unbounded
//! command channel (`backend.rs`). The UI is synchronous `poll`, so a single
//! serialized event stream drained at frame start gives the same
//! one-owner/one-direction discipline without locks, `watch` coalescing
//! surprises, or per-request oneshot bookkeeping; every command reply arrives
//! as an event and wakes Rune through the stored `Waker`. SQLite and network
//! work stay on the backend task, never in a frame.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::{Image, ImageCache, TextEdit, Tx, Waker};
use rune_kit::shell::PaneState;
use tuneport_core::{
    AutoMatchResult, BinaryStatus, Collection, Config, DownloadJob, ExecutorStatus, JobState,
    MatchCandidate, ProposedItem, Track, destination_for_job,
};

use crate::backend::{BackendEvent, BackendHandle, BackendPaths, Command};

/// Top-level destinations reachable from the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Library,
    Jobs,
    Settings,
}

impl Section {
    /// Title shown in the main toolbar.
    pub fn title(self) -> &'static str {
        match self {
            Self::Library => "Library",
            Self::Jobs => "Jobs",
            Self::Settings => "Settings",
        }
    }
}

/// Spotify connection state as presented by the UI (no profile API in M2, so
/// there is no display name to show).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpotifyState {
    NotConnected,
    Connecting,
    Connected,
}

impl SpotifyState {
    /// Whether the UI should present the connected library surface.
    pub fn is_connected(self) -> bool {
        matches!(self, Self::Connected)
    }
}

/// An error with the operation that produced it (`specs/07-ui.md`: errors
/// render with their operation context, never bare strings).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpError {
    pub operation: String,
    pub detail: String,
}

impl OpError {
    pub fn new(operation: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            operation: operation.into(),
            detail: detail.into(),
        }
    }

    /// Single-line contextual message, e.g. `Could not load tracks: …`.
    pub fn message(&self) -> String {
        format!("{}: {}", self.operation, self.detail)
    }
}

/// Tone of a transient UI message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastTone {
    Success,
    Info,
    Warning,
    Error,
}

/// Transient message rendered as an overlay. Errors keep their operation in
/// `title` and the underlying detail in `detail`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub tone: ToastTone,
    pub title: String,
    pub detail: Option<String>,
}

impl Toast {
    pub fn success(title: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            tone: ToastTone::Success,
            title: title.into(),
            detail,
        }
    }

    pub fn info(title: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            tone: ToastTone::Info,
            title: title.into(),
            detail,
        }
    }

    pub fn warning(title: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            tone: ToastTone::Warning,
            title: title.into(),
            detail,
        }
    }

    pub fn error(error: &OpError) -> Self {
        Self {
            tone: ToastTone::Error,
            title: error.operation.clone(),
            detail: Some(error.detail.clone()),
        }
    }
}

/// Library browse state: the collections page and the selected collection's
/// tracks page (both filled from core browse calls on the backend task).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibraryState {
    pub collections: Vec<Collection>,
    pub collections_total: u64,
    pub collections_offset: u64,
    pub collections_limit: u32,
    pub collections_loading: bool,
    pub collections_error: Option<OpError>,
    /// The collection whose tracks view is open, if any.
    pub selected_collection: Option<String>,
    pub tracks: Vec<Track>,
    pub tracks_total: u64,
    pub tracks_offset: u64,
    pub tracks_limit: u32,
    pub tracks_loading: bool,
    pub tracks_error: Option<OpError>,
}

/// Match-panel state for one track. `Loaded` carries the core's classification
/// (`AutoMatchResult`: ranked candidates plus auto-accept vs needs-review).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchState {
    Idle,
    Loading,
    Loaded(AutoMatchResult),
    Error(OpError),
}

/// Background yt-dlp/ffmpeg setup state shown in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YoutubeUiState {
    NotStarted,
    Initializing,
    Ready(BinaryStatus),
    Failed(OpError),
}

/// MCP endpoint state shown in Settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpUiState {
    pub starting: bool,
    pub endpoint: Option<String>,
    pub port: Option<u16>,
    pub error: Option<OpError>,
}

/// A field-level validation error produced before or during settings save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field: &'static str,
    pub message: String,
}

impl FieldError {
    fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

/// Editable Settings form. Text edits live in the UI state; the backend owns
/// validation (`Config::validate`/`save`) and live application to the queue and
/// MCP config.
#[derive(Clone, Debug)]
pub struct SettingsDraft {
    pub music_dir: TextEdit,
    pub confidence_floor: TextEdit,
    pub max_auto_batch: TextEdit,
    pub hourly_download_cap: TextEdit,
    pub concurrent_downloads: TextEdit,
    pub match_query_suffix: TextEdit,
    pub spotify_client_id: TextEdit,
    pub spotify_redirect_uri: TextEdit,
    pub mcp_port: TextEdit,
    /// Config key of the field the backend or draft parser flagged.
    pub invalid_field: Option<String>,
    pub field_error: Option<String>,
    pub saving: bool,
}

impl SettingsDraft {
    pub fn from_config(config: &Config) -> Self {
        let mut draft = Self {
            music_dir: TextEdit::new(String::new()),
            confidence_floor: TextEdit::new(String::new()),
            max_auto_batch: TextEdit::new(String::new()),
            hourly_download_cap: TextEdit::new(String::new()),
            concurrent_downloads: TextEdit::new(String::new()),
            match_query_suffix: TextEdit::new(String::new()),
            spotify_client_id: TextEdit::new(String::new()),
            spotify_redirect_uri: TextEdit::new(String::new()),
            mcp_port: TextEdit::new(String::new()),
            invalid_field: None,
            field_error: None,
            saving: false,
        };
        draft.sync_from(config);
        draft
    }

    /// Replaces every field from `config` (used on load and after a save).
    pub fn sync_from(&mut self, config: &Config) {
        self.music_dir
            .replace_text(config.music_dir.display().to_string());
        self.confidence_floor
            .replace_text(config.confidence_floor.to_string());
        self.max_auto_batch
            .replace_text(config.max_auto_batch.to_string());
        self.hourly_download_cap
            .replace_text(config.hourly_download_cap.to_string());
        self.concurrent_downloads
            .replace_text(config.concurrent_downloads.to_string());
        self.match_query_suffix
            .replace_text(config.match_query_suffix.clone());
        self.spotify_client_id
            .replace_text(config.spotify_client_id.clone());
        self.spotify_redirect_uri
            .replace_text(config.spotify_redirect_uri.clone());
        self.mcp_port.replace_text(config.mcp_port.to_string());
        self.invalid_field = None;
        self.field_error = None;
        self.saving = false;
    }

    /// Whether any field differs from the saved config.
    pub fn is_dirty(&self, config: &Config) -> bool {
        self.music_dir.text.trim() != config.music_dir.display().to_string()
            || self.confidence_floor.text.trim() != config.confidence_floor.to_string()
            || self.max_auto_batch.text.trim() != config.max_auto_batch.to_string()
            || self.hourly_download_cap.text.trim() != config.hourly_download_cap.to_string()
            || self.concurrent_downloads.text.trim() != config.concurrent_downloads.to_string()
            || self.match_query_suffix.text.trim() != config.match_query_suffix
            || self.spotify_client_id.text.trim() != config.spotify_client_id
            || self.spotify_redirect_uri.text.trim() != config.spotify_redirect_uri
            || self.mcp_port.text.trim() != config.mcp_port.to_string()
    }

    /// Parses the draft into a `Config`; numeric syntax errors are reported
    /// per field before the backend's core validation runs.
    pub fn to_config(&self) -> Result<Config, FieldError> {
        let confidence_floor_num =
            self.confidence_floor
                .text
                .trim()
                .parse::<u16>()
                .map_err(|_| {
                    FieldError::new(
                        "confidence_floor",
                        "Enter a whole number between 0 and 100.",
                    )
                })?;
        let confidence_floor = u8::try_from(confidence_floor_num).map_err(|_| {
            FieldError::new(
                "confidence_floor",
                "Enter a whole number between 0 and 100.",
            )
        })?;
        let max_auto_batch = self
            .max_auto_batch
            .text
            .trim()
            .parse::<usize>()
            .map_err(|_| FieldError::new("max_auto_batch", "Enter a whole number."))?;
        let hourly_download_cap = self
            .hourly_download_cap
            .text
            .trim()
            .parse::<u32>()
            .map_err(|_| FieldError::new("hourly_download_cap", "Enter a whole number."))?;
        let concurrent_downloads = self
            .concurrent_downloads
            .text
            .trim()
            .parse::<usize>()
            .map_err(|_| FieldError::new("concurrent_downloads", "Enter a whole number."))?;
        let mcp_port =
            self.mcp_port.text.trim().parse::<u16>().map_err(|_| {
                FieldError::new("mcp_port", "Enter a port number between 0 and 65535.")
            })?;

        Ok(Config {
            music_dir: PathBuf::from(self.music_dir.text.trim()),
            confidence_floor,
            max_auto_batch,
            hourly_download_cap,
            concurrent_downloads,
            match_query_suffix: self.match_query_suffix.text.trim().to_owned(),
            spotify_client_id: self.spotify_client_id.text.trim().to_owned(),
            spotify_redirect_uri: self.spotify_redirect_uri.text.trim().to_owned(),
            mcp_port,
        })
    }
}

/// Open reject-reason dialog for one pending job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectDialog {
    pub job_id: String,
    pub track_label: String,
    pub error: Option<String>,
}

/// Maps a human-picked track + candidate to the core proposal item.
/// `confidence` is carried through unchanged; the queue gates decide.
pub fn proposed_item(track: &Track, candidate: &MatchCandidate) -> ProposedItem {
    ProposedItem {
        video_id: candidate.video_id.clone(),
        track_name: track.name.clone(),
        artist_name: track.artists.first().cloned().unwrap_or_default(),
        all_artists: track.artists.clone(),
        use_artist_in_filename: true,
        confidence: candidate.confidence,
    }
}

/// Validates a completed job's output path against the core confinement rule
/// before the UI hands it to `Tx::open_path`.
pub fn confined_output_path(music_dir: &Path, job: &DownloadJob) -> Result<PathBuf, OpError> {
    let JobState::Completed { output_path } = &job.state else {
        return Err(OpError::new(
            "Could not open output",
            "The download has not completed.",
        ));
    };
    let expected = destination_for_job(music_dir, job)
        .map_err(|error| OpError::new("Could not open output", error.to_string()))?;
    if Path::new(output_path) != expected {
        return Err(OpError::new(
            "Could not open output",
            "The saved file is outside the current music folder.",
        ));
    }
    Ok(expected)
}

/// The single UI-thread application state.
pub struct AppState {
    /// Selected top-level destination.
    pub section: Section,
    /// Sidebar pane width/open state owned by `rune-kit`'s `SplitView`.
    pub sidebar: PaneState,
    /// Last loaded `config.toml` values (defaults before the backend loads).
    pub config: Config,
    /// Editable Settings form.
    pub settings: SettingsDraft,
    /// Spotify OAuth/connection state.
    pub spotify: SpotifyState,
    /// Library browse data.
    pub library: LibraryState,
    /// Track ids selected for batch actions on the current tracks page.
    pub selected_tracks: HashSet<String>,
    /// Track id shown in the match panel.
    pub active_track: Option<String>,
    /// Per-track match results/state.
    pub matches: HashMap<String, MatchState>,
    /// Chosen candidate video id per track id.
    pub picked_candidates: HashMap<String, String>,
    /// Jobs loaded from the queue (newest state from core on refresh).
    pub jobs: Vec<DownloadJob>,
    /// Latest executor rate-cap status for "waiting for rate window" labels.
    pub executor_status: Option<ExecutorStatus>,
    /// Reject dialog metadata; the reason text lives in `reject_reason`.
    pub reject_dialog: Option<RejectDialog>,
    pub reject_reason: TextEdit,
    /// Managed yt-dlp/ffmpeg setup state.
    pub youtube: YoutubeUiState,
    /// True while Settings' "Check for updates" is running.
    pub binaries_updating: bool,
    /// Loopback MCP server state.
    pub mcp: McpUiState,
    /// Current transient message, if any.
    pub toast: Option<Toast>,
    /// Decoded cover art by URL (seeded scene SVGs or backend-fetched bytes).
    pub art: HashMap<String, Image>,
    /// URLs already requested from the backend.
    pub art_requested: HashSet<String>,
    pub(crate) art_cache: Option<ImageCache>,
    /// Background task channels; `None` during headless scenes/snapshots.
    pub backend: Option<BackendHandle>,
    /// Rune waker used by the background task to schedule a poll.
    pub waker: Option<Waker>,
    /// Explicit backend paths for tests; `None` uses production locations.
    pub(crate) backend_paths: Option<BackendPaths>,
    /// Temporary directories kept alive by scenes (job output placeholders).
    pub(crate) scene_keepalive: Vec<tempfile::TempDir>,
}

impl AppState {
    /// Clean initial state: Library screen, default config, no services.
    pub fn new() -> Self {
        let config = Config::default();
        Self {
            section: Section::Library,
            sidebar: PaneState::new(248.0).range(208.0, 336.0),
            settings: SettingsDraft::from_config(&config),
            config,
            spotify: SpotifyState::NotConnected,
            library: LibraryState::default(),
            selected_tracks: HashSet::new(),
            active_track: None,
            matches: HashMap::new(),
            picked_candidates: HashMap::new(),
            jobs: Vec::new(),
            executor_status: None,
            reject_dialog: None,
            reject_reason: TextEdit::new(String::new()),
            youtube: YoutubeUiState::NotStarted,
            binaries_updating: false,
            mcp: McpUiState::default(),
            toast: None,
            art: HashMap::new(),
            art_requested: HashSet::new(),
            art_cache: None,
            backend: None,
            waker: None,
            backend_paths: None,
            scene_keepalive: Vec::new(),
        }
    }

    /// Overrides backend paths (tests and the scripted e2e app).
    pub fn with_backend_paths(mut self, paths: BackendPaths) -> Self {
        self.backend_paths = Some(paths);
        self
    }

    /// Jobs waiting for a human decision, in creation order.
    pub fn pending_jobs(&self) -> Vec<&DownloadJob> {
        self.jobs
            .iter()
            .filter(|job| matches!(job.state, JobState::PendingApproval))
            .collect()
    }

    /// Jobs waiting for a human decision: the persistent approval-inbox count.
    ///
    /// This is a presentation count over core state; the approval gate itself
    /// is applied by `tuneport_core::Queue`.
    pub fn pending_approvals(&self) -> usize {
        self.pending_jobs().len()
    }

    /// Whether `job_id` is a queued job held back by the rolling-hour cap.
    pub fn waiting_for_rate_window(&self, job_id: &str) -> bool {
        self.executor_status.as_ref().is_some_and(|status| {
            status.rate_limited && status.waiting_job_ids.iter().any(|id| id == job_id)
        })
    }

    /// Starts the background service task once (called from `on_ready`).
    ///
    /// Sends failures to the UI as a contextual toast instead of panicking.
    pub fn start_backend(&mut self) {
        if self.backend.is_some() {
            return;
        }
        let Some(waker) = self.waker.clone() else {
            tracing::warn!("background services not started: UI waker was never registered");
            let error = OpError::new(
                "Could not start background services",
                "The UI waker was not registered.",
            );
            self.toast = Some(Toast::error(&error));
            return;
        };
        let spawn_result = match self.backend_paths.clone() {
            Some(paths) => BackendHandle::spawn_with(waker, paths),
            None => BackendHandle::spawn(waker),
        };
        match spawn_result {
            Ok(handle) => {
                tracing::info!("background services started");
                self.backend = Some(handle);
            }
            Err(detail) => {
                let error = OpError::new("Could not start background services", detail);
                tracing::error!("{}", error.message());
                self.toast = Some(Toast::error(&error));
            }
        }
    }

    /// Sends a command to the background task if it is running.
    pub fn send_command(&self, command: Command) -> bool {
        self.backend
            .as_ref()
            .is_some_and(|backend| backend.send(command))
    }

    // ---------------------------------------------------------------------
    // Artwork
    // ---------------------------------------------------------------------

    fn ensure_art_cache(&mut self) -> &ImageCache {
        let waker = self.waker.clone().unwrap_or_else(|| Arc::new(|| {}));
        self.art_cache.get_or_insert_with(|| ImageCache::new(waker))
    }

    /// Decodes and stores a seeded (scene) image, waiting for the decode so
    /// headless snapshots are deterministic.
    pub fn seed_art(&mut self, key: &str, bytes: &[u8]) {
        let cache = self.ensure_art_cache();
        let image = cache.load(Arc::<[u8]>::from(bytes.to_vec()));
        let _ = image.wait();
        self.art.insert(key.to_owned(), image);
    }

    /// Stores backend-fetched image bytes (decode completes off the UI
    /// thread and the image cache wakes Rune when ready).
    pub fn install_art(&mut self, key: &str, bytes: Arc<[u8]>) {
        let cache = self.ensure_art_cache();
        let image = cache.load(bytes);
        self.art.insert(key.to_owned(), image);
    }

    // ---------------------------------------------------------------------
    // Navigation / library actions (presentation → backend commands)
    // ---------------------------------------------------------------------

    pub fn connect_spotify(&mut self) {
        if self.spotify == SpotifyState::Connecting {
            return;
        }
        if self.config.spotify_client_id.trim().is_empty() {
            let error = OpError::new(
                "Could not connect Spotify",
                "Add a Spotify client ID in Settings first.",
            );
            self.toast = Some(Toast::error(&error));
            return;
        }
        if self.send_command(Command::ConnectSpotify) {
            self.spotify = SpotifyState::Connecting;
            self.library.collections_error = None;
        } else {
            let error = OpError::new(
                "Could not connect Spotify",
                "Background service is not running.",
            );
            self.toast = Some(Toast::error(&error));
        }
    }

    /// Settings' Connect/Reconnect button: refuses to start while the draft
    /// holds unsaved Spotify credentials so the saved config stays the source
    /// of truth.
    pub fn connect_spotify_from_settings(&mut self) {
        if self.settings.is_dirty(&self.config) {
            let error = OpError::new(
                "Could not connect Spotify",
                "Save your settings before connecting Spotify.",
            );
            self.toast = Some(Toast::error(&error));
            return;
        }
        self.connect_spotify();
    }

    pub fn load_collections_page(&mut self, offset: u64) {
        self.library.collections_loading = true;
        self.library.collections_error = None;
        self.library.collections_offset = offset;
        if !self.send_command(Command::LoadCollections { offset }) {
            self.library.collections_loading = false;
            self.library.collections_error = Some(OpError::new(
                "Could not load collections",
                "Background service is not running.",
            ));
        }
    }

    pub fn open_collection(&mut self, collection_id: &str) {
        self.library.selected_collection = Some(collection_id.to_owned());
        self.library.tracks.clear();
        self.library.tracks_total = 0;
        self.library.tracks_offset = 0;
        self.library.tracks_limit = 0;
        self.library.tracks_loading = true;
        self.library.tracks_error = None;
        self.selected_tracks.clear();
        self.active_track = None;
        self.matches.clear();
        self.picked_candidates.clear();
        if !self.send_command(Command::LoadTracks {
            collection_id: collection_id.to_owned(),
            offset: 0,
        }) {
            self.library.tracks_loading = false;
            self.library.tracks_error = Some(OpError::new(
                "Could not load tracks",
                "Background service is not running.",
            ));
        }
    }

    pub fn leave_collection(&mut self) {
        self.library.selected_collection = None;
        self.library.tracks.clear();
        self.library.tracks_total = 0;
        self.library.tracks_offset = 0;
        self.library.tracks_limit = 0;
        self.library.tracks_loading = false;
        self.library.tracks_error = None;
        self.selected_tracks.clear();
        self.active_track = None;
        self.matches.clear();
        self.picked_candidates.clear();
    }

    pub fn load_tracks_page(&mut self, offset: u64) {
        let Some(collection_id) = self.library.selected_collection.clone() else {
            return;
        };
        self.library.tracks_loading = true;
        self.library.tracks_error = None;
        self.library.tracks_offset = offset;
        self.selected_tracks.clear();
        self.active_track = None;
        if !self.send_command(Command::LoadTracks {
            collection_id,
            offset,
        }) {
            self.library.tracks_loading = false;
            self.library.tracks_error = Some(OpError::new(
                "Could not load tracks",
                "Background service is not running.",
            ));
        }
    }

    pub fn find_track(&self, track_id: &str) -> Option<&Track> {
        self.library
            .tracks
            .iter()
            .find(|track| track.id == track_id)
    }

    pub fn toggle_track_selected(&mut self, track_id: &str) {
        if !self.selected_tracks.remove(track_id) {
            self.selected_tracks.insert(track_id.to_owned());
        }
    }

    pub fn page_all_selected(&self) -> bool {
        !self.library.tracks.is_empty()
            && self
                .library
                .tracks
                .iter()
                .all(|track| self.selected_tracks.contains(&track.id))
    }

    pub fn page_any_selected(&self) -> bool {
        self.library
            .tracks
            .iter()
            .any(|track| self.selected_tracks.contains(&track.id))
    }

    pub fn toggle_select_page(&mut self) {
        if self.page_all_selected() {
            self.selected_tracks.clear();
        } else {
            self.selected_tracks
                .extend(self.library.tracks.iter().map(|track| track.id.clone()));
        }
    }

    pub fn select_active_track(&mut self, track_id: &str) {
        self.active_track = Some(track_id.to_owned());
    }

    pub fn match_track(&mut self, track: &Track) {
        self.active_track = Some(track.id.clone());
        self.picked_candidates.remove(&track.id);
        if self.send_command(Command::MatchTrack {
            track: track.clone(),
        }) {
            self.matches.insert(track.id.clone(), MatchState::Loading);
        } else {
            let error = OpError::new(
                format!("Could not match “{}”", track.name),
                "Background service is not running.",
            );
            self.matches
                .insert(track.id.clone(), MatchState::Error(error.clone()));
            self.toast = Some(Toast::error(&error));
        }
    }

    pub fn auto_match_selected(&mut self) {
        let tracks: Vec<Track> = self
            .library
            .tracks
            .iter()
            .filter(|track| self.selected_tracks.contains(&track.id))
            .cloned()
            .collect();
        if tracks.is_empty() {
            return;
        }
        for track in &tracks {
            self.picked_candidates.remove(&track.id);
            self.matches.insert(track.id.clone(), MatchState::Loading);
        }
        if !self.send_command(Command::AutoMatchTracks {
            tracks: tracks.clone(),
        }) {
            for track in tracks {
                let error = OpError::new(
                    format!("Could not match “{}”", track.name),
                    "Background service is not running.",
                );
                self.matches
                    .insert(track.id.clone(), MatchState::Error(error));
            }
            let error = OpError::new(
                "Could not auto-match tracks",
                "Background service is not running.",
            );
            self.toast = Some(Toast::error(&error));
        }
    }

    /// Tracks selected on this page that already have a human-confirmed
    /// candidate (auto-accepted suggestion or manual pick), in page order.
    pub fn queueable_selected_items(&self) -> Vec<ProposedItem> {
        let mut items = Vec::new();
        for track in &self.library.tracks {
            if !self.selected_tracks.contains(&track.id) {
                continue;
            }
            let Some(picked) = self.picked_candidates.get(&track.id) else {
                continue;
            };
            let Some(MatchState::Loaded(result)) = self.matches.get(&track.id) else {
                continue;
            };
            let Some(candidate) = result
                .candidates
                .iter()
                .find(|candidate| &candidate.video_id == picked)
            else {
                continue;
            };
            items.push(proposed_item(track, candidate));
        }
        items
    }

    pub fn queue_selected(&mut self) {
        let items = self.queueable_selected_items();
        if items.is_empty() {
            let error = OpError::new(
                "Could not queue downloads",
                "Match the selected tracks and pick a candidate first.",
            );
            self.toast = Some(Toast::error(&error));
            return;
        }
        let count = items.len();
        if !self.send_command(Command::ProposeDownloads { items, note: None }) {
            let error = OpError::new(
                "Could not queue downloads",
                "Background service is not running.",
            );
            self.toast = Some(Toast::error(&error));
        } else {
            tracing::debug!(count, "requested download proposals");
        }
    }

    pub fn queue_download(&mut self, track: &Track, candidate: &MatchCandidate) {
        self.picked_candidates
            .insert(track.id.clone(), candidate.video_id.clone());
        let item = proposed_item(track, candidate);
        if !self.send_command(Command::ProposeDownloads {
            items: vec![item],
            note: None,
        }) {
            let error = OpError::new(
                "Could not queue download",
                "Background service is not running.",
            );
            self.toast = Some(Toast::error(&error));
        }
    }

    // ---------------------------------------------------------------------
    // Job actions (human-only; backend calls Queue::approve/reject)
    // ---------------------------------------------------------------------

    pub fn approve_job(&mut self, job_id: &str) {
        if !self.send_command(Command::ApproveJob {
            job_id: job_id.to_owned(),
        }) {
            let error = OpError::new(
                "Could not approve download",
                "Background service is not running.",
            );
            self.toast = Some(Toast::error(&error));
        }
    }

    pub fn open_reject_dialog(&mut self, job: &DownloadJob) {
        self.reject_reason.replace_text("");
        self.reject_dialog = Some(RejectDialog {
            job_id: job.id.clone(),
            track_label: format!("{} — {}", job.artist_name, job.track_name),
            error: None,
        });
    }

    pub fn cancel_reject_dialog(&mut self) {
        self.reject_dialog = None;
        self.reject_reason.replace_text("");
    }

    pub fn confirm_reject(&mut self) {
        let reason = self.reject_reason.text.trim().to_owned();
        let Some(dialog) = self.reject_dialog.as_mut() else {
            return;
        };
        if reason.is_empty() {
            dialog.error = Some("Enter a reason before rejecting.".to_owned());
            return;
        }
        let job_id = dialog.job_id.clone();
        self.reject_dialog = None;
        self.reject_reason.replace_text("");
        if !self.send_command(Command::RejectJob { job_id, reason }) {
            let error = OpError::new(
                "Could not reject download",
                "Background service is not running.",
            );
            self.toast = Some(Toast::error(&error));
        }
    }

    // ---------------------------------------------------------------------
    // Settings / binaries
    // ---------------------------------------------------------------------

    pub fn submit_settings(&mut self) {
        if self.settings.saving {
            return;
        }
        match self.settings.to_config() {
            Ok(config) => {
                self.settings.invalid_field = None;
                self.settings.field_error = None;
                if self.send_command(Command::SaveSettings { config }) {
                    self.settings.saving = true;
                } else {
                    let error = OpError::new(
                        "Could not save settings",
                        "Background service is not running.",
                    );
                    self.settings.saving = false;
                    self.toast = Some(Toast::error(&error));
                }
            }
            Err(field_error) => {
                let detail = format!("{}: {}", field_error.field, field_error.message);
                self.settings.invalid_field = Some(field_error.field.to_owned());
                self.settings.field_error = Some(field_error.message);
                let error = OpError::new("Could not save settings", detail);
                self.toast = Some(Toast::error(&error));
            }
        }
    }

    pub fn check_binary_updates(&mut self) {
        if self.binaries_updating {
            return;
        }
        if self.send_command(Command::UpdateBinaries) {
            self.binaries_updating = true;
        } else {
            let error = OpError::new(
                "Could not check for yt-dlp updates",
                "Background service is not running.",
            );
            self.toast = Some(Toast::error(&error));
        }
    }

    pub fn retry_youtube(&mut self) {
        if !self.send_command(Command::RetryYoutube) {
            let error = OpError::new(
                "Could not retry yt-dlp setup",
                "Background service is not running.",
            );
            self.toast = Some(Toast::error(&error));
        } else {
            self.youtube = YoutubeUiState::Initializing;
        }
    }

    /// Asks the backend for album art needed by the current screen that is not
    /// decoded or already requested yet.
    fn request_missing_art(&mut self) {
        let mut candidates: Vec<String> = Vec::new();
        for collection in &self.library.collections {
            if let Some(url) = &collection.art {
                candidates.push(url.clone());
            }
        }
        for track in &self.library.tracks {
            if let Some(url) = &track.album_art {
                candidates.push(url.clone());
            }
        }
        let mut batch: Vec<String> = Vec::new();
        for url in candidates {
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                continue;
            }
            if self.art.contains_key(&url)
                || self.art_requested.contains(&url)
                || batch.contains(&url)
            {
                continue;
            }
            batch.push(url);
        }
        if batch.is_empty() {
            return;
        }
        if self.send_command(Command::FetchArt {
            urls: batch.clone(),
        }) {
            self.art_requested.extend(batch);
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

/// `AppSpec::setup`: stores the Rune waker for background work without
/// performing any I/O (headless scenes/snapshots also run `setup`).
pub fn setup(state: &mut AppState, waker: Waker) {
    state.waker = Some(waker.clone());
    if state.art_cache.is_none() {
        state.art_cache = Some(ImageCache::new(waker));
    }
}

/// `AppSpec::poll`: drains backend events into state before input/view runs.
///
/// Returns `true` only when visible state changed. Does nothing when no
/// backend is running (headless snapshots).
pub fn poll(state: &mut AppState, _now: f64, _tx: &mut Tx) -> bool {
    let mut events = Vec::new();
    if let Some(backend) = state.backend.as_mut() {
        while let Some(event) = backend.try_recv_event() {
            events.push(event);
        }
    }

    let mut changed = false;
    for event in events {
        if apply_event(state, event) {
            changed = true;
        }
    }
    state.request_missing_art();
    changed
}

fn apply_event(state: &mut AppState, event: BackendEvent) -> bool {
    match event {
        BackendEvent::Toast(toast) => {
            if state.toast.as_ref() == Some(&toast) {
                false
            } else {
                state.toast = Some(toast);
                true
            }
        }
        BackendEvent::ConfigSynced(config) => {
            let draft_clean = !state.settings.is_dirty(&state.config);
            let changed = state.config != config;
            state.config = config;
            if draft_clean {
                state.settings.sync_from(&state.config);
            }
            changed
        }
        BackendEvent::Jobs(mut jobs) => {
            // Preserve the highest live progress already shown for a job that
            // is still Active (persisted progress can lag a just-delivered
            // event). Completed rows reset to 0 in the store by invariant and
            // are rendered as 100% by state, never by their stored progress.
            for job in &mut jobs {
                if matches!(job.state, JobState::Active)
                    && let Some(previous) = state.jobs.iter().find(|previous| previous.id == job.id)
                    && matches!(previous.state, JobState::Active)
                {
                    job.progress = job.progress.max(previous.progress);
                }
            }
            if state.jobs == jobs {
                false
            } else {
                state.jobs = jobs;
                true
            }
        }
        BackendEvent::Progress(progress) => {
            let Some(job) = state.jobs.iter_mut().find(|job| job.id == progress.job_id) else {
                return false;
            };
            if matches!(job.state, JobState::Active)
                && progress.progress <= 100
                && progress.progress > job.progress
            {
                job.progress = progress.progress;
                true
            } else {
                false
            }
        }
        BackendEvent::RateStatus(status) => {
            if state.executor_status == status {
                false
            } else {
                state.executor_status = status;
                true
            }
        }
        BackendEvent::Spotify(spotify) => {
            if state.spotify == spotify {
                false
            } else {
                state.spotify = spotify;
                true
            }
        }
        BackendEvent::CollectionsLoading { offset } => {
            state.library.collections_loading = true;
            state.library.collections_error = None;
            state.library.collections_offset = offset;
            true
        }
        BackendEvent::CollectionsLoaded { page } => {
            state.library.collections = page.collections;
            state.library.collections_total = page.total;
            state.library.collections_offset = page.offset;
            state.library.collections_limit = page.limit;
            state.library.collections_loading = false;
            state.library.collections_error = None;
            true
        }
        BackendEvent::CollectionsFailed(error) => {
            state.library.collections_loading = false;
            state.library.collections_error = Some(error);
            true
        }
        BackendEvent::TracksLoading {
            collection_id,
            offset,
        } => {
            if state.library.selected_collection.as_deref() != Some(collection_id.as_str()) {
                return false;
            }
            state.library.tracks_loading = true;
            state.library.tracks_error = None;
            state.library.tracks_offset = offset;
            true
        }
        BackendEvent::TracksLoaded {
            collection_id,
            page,
        } => {
            if state.library.selected_collection.as_deref() != Some(collection_id.as_str()) {
                return false;
            }
            state.library.tracks = page.tracks;
            state.library.tracks_total = page.total;
            state.library.tracks_offset = page.offset;
            state.library.tracks_limit = page.limit;
            state.library.tracks_loading = false;
            state.library.tracks_error = None;
            let present: HashSet<String> =
                state.library.tracks.iter().map(|t| t.id.clone()).collect();
            state.selected_tracks.retain(|id| present.contains(id));
            if state
                .active_track
                .as_ref()
                .is_some_and(|id| !present.contains(id))
            {
                state.active_track = None;
            }
            true
        }
        BackendEvent::TracksFailed {
            collection_id,
            error,
        } => {
            if state.library.selected_collection.as_deref() != Some(collection_id.as_str()) {
                return false;
            }
            state.library.tracks_loading = false;
            state.library.tracks_error = Some(error);
            true
        }
        BackendEvent::MatchLoading { track_id } => {
            state.picked_candidates.remove(&track_id);
            state.matches.insert(track_id, MatchState::Loading);
            true
        }
        BackendEvent::MatchLoaded { track_id, result } => {
            if result.decision == tuneport_core::AutoMatchDecision::AutoAccept
                && let Some(best) = result.candidates.first()
            {
                state
                    .picked_candidates
                    .insert(track_id.clone(), best.video_id.clone());
            } else {
                let keep = state
                    .picked_candidates
                    .get(&track_id)
                    .is_some_and(|picked| {
                        result
                            .candidates
                            .iter()
                            .any(|candidate| &candidate.video_id == picked)
                    });
                if !keep {
                    state.picked_candidates.remove(&track_id);
                }
            }
            state.matches.insert(track_id, MatchState::Loaded(result));
            true
        }
        BackendEvent::MatchFailed { track_id, error } => {
            state.picked_candidates.remove(&track_id);
            state.matches.insert(track_id, MatchState::Error(error));
            true
        }
        BackendEvent::SettingsSaved { config } => {
            state.config = config;
            state.settings.sync_from(&state.config);
            true
        }
        BackendEvent::SettingsSaveFailed { field, error } => {
            state.settings.saving = false;
            state.settings.invalid_field = field;
            state.settings.field_error = Some(error.detail);
            true
        }
        BackendEvent::Youtube(youtube) => {
            if state.youtube == youtube {
                false
            } else {
                state.youtube = youtube;
                true
            }
        }
        BackendEvent::BinariesUpdating(updating) => {
            if state.binaries_updating == updating {
                false
            } else {
                state.binaries_updating = updating;
                true
            }
        }
        BackendEvent::Mcp(mcp) => {
            if state.mcp == mcp {
                false
            } else {
                state.mcp = mcp;
                true
            }
        }
        BackendEvent::Art { url, bytes } => {
            state.install_art(&url, bytes);
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuneport_core::{Initiator, ProposedItem};

    #[test]
    fn settings_draft_round_trips_config_and_detects_dirty_fields() {
        let config = Config::default();
        let mut draft = SettingsDraft::from_config(&config);
        assert!(!draft.is_dirty(&config));
        assert_eq!(draft.to_config().expect("defaults parse"), config);

        draft.confidence_floor.replace_text("120");
        assert!(draft.is_dirty(&config));
        let parsed = draft.to_config().expect("120 parses; core validates range");
        assert_eq!(parsed.confidence_floor, 120);

        draft.confidence_floor.replace_text("high");
        let error = draft.to_config().expect_err("non-number is rejected");
        assert_eq!(error.field, "confidence_floor");
        assert!(error.message.contains("whole number"), "{}", error.message);
    }

    #[test]
    fn settings_draft_reports_each_numeric_field() {
        let config = Config::default();
        for field in [
            "max_auto_batch",
            "hourly_download_cap",
            "concurrent_downloads",
            "mcp_port",
        ] {
            let mut draft = SettingsDraft::from_config(&config);
            let target = match field {
                "max_auto_batch" => &mut draft.max_auto_batch,
                "hourly_download_cap" => &mut draft.hourly_download_cap,
                "concurrent_downloads" => &mut draft.concurrent_downloads,
                _ => &mut draft.mcp_port,
            };
            target.replace_text("nope");
            let error = draft.to_config().expect_err("non-number is rejected");
            assert_eq!(error.field, field);
        }
    }

    #[test]
    fn configured_floor_above_u8_is_a_field_error() {
        let mut draft = SettingsDraft::from_config(&Config::default());
        draft.confidence_floor.replace_text("999");
        let error = draft.to_config().expect_err("out of u8 range");
        assert_eq!(error.field, "confidence_floor");
    }

    #[test]
    fn proposed_item_carries_candidate_confidence_and_track_artists() {
        let track = Track {
            id: "t1".into(),
            name: "Low Tide".into(),
            artists: vec!["Mira Vale".into(), "Guest".into()],
            album_name: Some("Low Tide".into()),
            album_art: None,
            duration_ms: 214_000,
            explicit: false,
        };
        let candidate = MatchCandidate {
            video_id: "MvLowTide01".into(),
            title: "Low Tide".into(),
            channel: None,
            duration_secs: Some(214),
            confidence: Some(96),
            explicit: false,
            clean: false,
            thumbnail: None,
        };
        let item = proposed_item(&track, &candidate);
        assert_eq!(item.video_id, "MvLowTide01");
        assert_eq!(item.track_name, "Low Tide");
        assert_eq!(item.artist_name, "Mira Vale");
        assert_eq!(item.all_artists, vec!["Mira Vale", "Guest"]);
        assert!(item.use_artist_in_filename);
        assert_eq!(item.confidence, Some(96));
    }

    #[test]
    fn confined_output_path_accepts_only_job_filename_under_music_dir() {
        let music = PathBuf::from("music-root");
        let job = DownloadJob {
            id: "job-1".into(),
            video_id: "jNQXAC9IVRw".into(),
            track_name: "Song".into(),
            artist_name: "Artist".into(),
            all_artists: vec!["Artist".into()],
            use_artist_in_filename: true,
            filename: "Artist - Song.mp3".into(),
            requested_by: Initiator::Human,
            note: None,
            approval_reason: None,
            state: JobState::Completed {
                output_path: "music-root/Artist - Song.mp3".into(),
            },
            progress: 0,
            created_at: "2026-12-19T00:00:00.000Z".into(),
            updated_at: "2026-12-19T00:00:01.000Z".into(),
        };
        let resolved = confined_output_path(&music, &job).expect("confined output");
        assert_eq!(resolved, music.join("Artist - Song.mp3"));

        let mut escaped = job.clone();
        escaped.state = JobState::Completed {
            output_path: "elsewhere/Artist - Song.mp3".into(),
        };
        let error = confined_output_path(&music, &escaped).expect_err("outside music dir");
        assert!(error.message().contains("outside the current music folder"));

        let mut not_done = job;
        not_done.state = JobState::Queued;
        let error = confined_output_path(&music, &not_done).expect_err("not completed");
        assert!(error.message().contains("has not completed"));
    }

    #[test]
    fn progress_event_never_regresses_completed_job_to_zero() {
        let mut state = AppState::new();
        let mut job = sample_job("job-1");
        job.state = JobState::Completed {
            output_path: "music/Artist - Song.mp3".into(),
        };
        job.progress = 0;
        state.jobs = vec![job];

        let changed = apply_event(
            &mut state,
            BackendEvent::Progress(tuneport_core::ProgressEvent {
                job_id: "job-1".into(),
                progress: 40,
            }),
        );
        assert!(!changed);
        assert_eq!(state.jobs[0].progress, 0);
        assert!(matches!(state.jobs[0].state, JobState::Completed { .. }));
    }

    #[test]
    fn active_progress_event_updates_and_snapshot_keeps_maximum() {
        let mut state = AppState::new();
        let mut job = sample_job("job-1");
        job.state = JobState::Active;
        job.progress = 10;
        state.jobs = vec![job];

        assert!(apply_event(
            &mut state,
            BackendEvent::Progress(tuneport_core::ProgressEvent {
                job_id: "job-1".into(),
                progress: 42,
            }),
        ));
        assert_eq!(state.jobs[0].progress, 42);

        let mut stale = sample_job("job-1");
        stale.state = JobState::Active;
        stale.progress = 30;
        let changed = apply_event(&mut state, BackendEvent::Jobs(vec![stale]));
        assert!(
            !changed,
            "merged snapshot with the same maximum changes nothing"
        );
        assert_eq!(
            state.jobs[0].progress, 42,
            "stale snapshot must not regress"
        );
    }

    #[test]
    fn reject_dialog_requires_a_reason_before_dispatching_the_human_action() {
        let mut state = AppState::new();
        let mut job = sample_job("job-pending");
        job.state = JobState::PendingApproval;
        state.jobs = vec![job.clone()];
        state.open_reject_dialog(&job);

        state.confirm_reject();
        let dialog = state
            .reject_dialog
            .as_ref()
            .expect("dialog stays open without a reason");
        assert_eq!(
            dialog.error.as_deref(),
            Some("Enter a reason before rejecting.")
        );
        assert!(state.jobs[0].state == JobState::PendingApproval);

        state.reject_reason.replace_text("Live version");
        state.confirm_reject();
        assert!(state.reject_dialog.is_none());
        let toast = state.toast.expect("missing-backend toast");
        assert_eq!(toast.title, "Could not reject download");
        assert!(
            toast
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("Background service is not running"))
        );
    }

    fn sample_job(id: &str) -> DownloadJob {
        let item = ProposedItem {
            video_id: "jNQXAC9IVRw".into(),
            track_name: "Song".into(),
            artist_name: "Artist".into(),
            all_artists: vec!["Artist".into()],
            use_artist_in_filename: true,
            confidence: Some(90),
        };
        DownloadJob {
            id: id.into(),
            video_id: item.video_id,
            track_name: item.track_name,
            artist_name: item.artist_name,
            all_artists: item.all_artists,
            use_artist_in_filename: true,
            filename: "Artist - Song.mp3".into(),
            requested_by: Initiator::Human,
            note: None,
            approval_reason: None,
            state: JobState::Queued,
            progress: 0,
            created_at: "2026-12-19T00:00:00.000Z".into(),
            updated_at: "2026-12-19T00:00:01.000Z".into(),
        }
    }
}
