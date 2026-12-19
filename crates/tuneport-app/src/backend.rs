//! Background service (`specs/07-ui.md`, `specs/01-architecture.md`,
//! `specs/05-queue.md`).
//!
//! The UI thread never performs I/O. A Tokio task owns the core `Queue`, the
//! download `Executor` (real `Youtube` downloader), the Spotify client, the
//! loopback `TuneportMcp` server, and the live MCP config; it receives
//! [`Command`]s from UI handlers and publishes [`BackendEvent`]s back to
//! [`crate::state::AppState`] before waking Rune with the stored waker.
//!
//! Startup order (nothing downloads before the UI can see it):
//! 1. load config, open store + queue (startup recovery), publish the initial
//!    jobs snapshot;
//! 2. attach a saved Spotify session if present, start the loopback MCP server
//!    (auto-assigning and persisting `mcp_port` on first run);
//! 3. initialize the managed yt-dlp/ffmpeg binaries off the UI task, then
//!    create and start the executor and subscribe to its progress events.
//!
//! Settings save flow: validate (`Config::validate`), persist atomically
//! (`save_to_path`), reconfigure the live queue, update the MCP `LiveConfig`,
//! and (when the MCP port changed) bind the new loopback endpoint before
//! swapping servers.
//!
//! The crate never implements queue gates, matching, filename rules, or
//! confidence math itself: it only calls `tuneport-core` and `tuneport-mcp`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use rune::Waker;
use tokio::runtime::Handle;
use tokio::sync::{broadcast, mpsc};
use tuneport_core::spotify::{
    API_BASE_URL, SpotifyClient, SpotifyClientConfig, TOKEN_ENDPOINT, TokenStore,
};
use tuneport_core::youtube::Youtube;
use tuneport_core::{
    ApprovalReason, BinaryStatus, CollectionPage, Config, DEFAULT_MATCH_SEARCH_LIMIT, DownloadJob,
    Downloader, Error as CoreError, Executor, ExecutorStatus, Initiator, JobFilter, JobState,
    MatchOptions, ProgressEvent, ProposalOutcome, ProposedItem, Queue, Store, Track, TrackPage,
    auto_match_track,
};
use tuneport_mcp::{BoundMcpServer, LiveConfig, McpConfig, TuneportMcp};

use crate::state::{McpUiState, OpError, SpotifyState, Toast, ToastTone, YoutubeUiState};

/// Page sizes requested from the Spotify library endpoints (both within the
/// core's per-endpoint limits).
const COLLECTIONS_PAGE_SIZE: u32 = 12;
const TRACK_PAGE_SIZE: u32 = 25;

/// How often the backend polls `Queue::list` / `Executor::status` while live
/// work exists. Progress percentages also arrive immediately over the
/// executor's broadcast channel.
const POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Largest image response accepted for album art.
const MAX_ART_BYTES: usize = 4 * 1024 * 1024;

/// Filesystem locations the backend owns. Production resolves the
/// architecture paths; tests pass a temporary root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendPaths {
    pub config_path: PathBuf,
    pub db_path: PathBuf,
    pub binaries_dir: PathBuf,
    pub token_file: PathBuf,
}

impl BackendPaths {
    /// Architecture default paths under `{config_dir}/tuneport/`.
    pub fn production() -> Result<Self, String> {
        let config_path = Config::default_location().map_err(|error| error.to_string())?;
        let db_path = Store::default_location().map_err(|error| error.to_string())?;
        let token_store = TokenStore::default_location().map_err(|error| error.to_string())?;
        let base = config_path
            .parent()
            .ok_or_else(|| "config path has no parent directory".to_owned())?
            .to_path_buf();
        Ok(Self {
            config_path,
            db_path,
            binaries_dir: base.join("bin"),
            token_file: token_store.path().to_path_buf(),
        })
    }

    /// Test paths rooted at `root` (`config.toml`, `tuneport.db`, `bin/`,
    /// `spotify_token.json`).
    pub fn for_test_root(root: &Path) -> Self {
        Self {
            config_path: root.join("config.toml"),
            db_path: root.join("tuneport.db"),
            binaries_dir: root.join("bin"),
            token_file: root.join("spotify_token.json"),
        }
    }

    fn youtube_output_dir(&self) -> PathBuf {
        self.config_path
            .parent()
            .map(|parent| parent.join("youtube"))
            .unwrap_or_else(|| PathBuf::from("youtube"))
    }
}

/// Commands sent from the UI thread to the background service task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Reload jobs and executor status from core state.
    Refresh,
    /// Ask the backend to download artwork for display (http/https URLs only).
    FetchArt {
        urls: Vec<String>,
    },
    /// Run the PKCE browser flow with the saved Spotify client id/redirect URI.
    ConnectSpotify,
    LoadCollections {
        offset: u64,
    },
    LoadTracks {
        collection_id: String,
        offset: u64,
    },
    /// Run the core match flow for one track.
    MatchTrack {
        track: Track,
    },
    /// Run the core auto-match flow for each selected track (suggestions only).
    AutoMatchTracks {
        tracks: Vec<Track>,
    },
    /// Human-initiated proposal (the only queue entry point for UI actions).
    ProposeDownloads {
        items: Vec<ProposedItem>,
        note: Option<String>,
    },
    /// Human-only approval of a `PendingApproval` job.
    ApproveJob {
        job_id: String,
    },
    /// Human-only rejection of a `PendingApproval` job.
    RejectJob {
        job_id: String,
        reason: String,
    },
    /// Validate, save, and live-apply a new configuration.
    SaveSettings {
        config: Config,
    },
    /// Run the managed yt-dlp update passthrough.
    UpdateBinaries,
    /// Retry managed binary setup after a failure.
    RetryYoutube,
}

/// Events published by the background task to the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendEvent {
    Toast(Toast),
    ConfigSynced(Config),
    Jobs(Vec<DownloadJob>),
    Progress(ProgressEvent),
    RateStatus(Option<ExecutorStatus>),
    Spotify(SpotifyState),
    CollectionsLoading {
        offset: u64,
    },
    CollectionsLoaded {
        page: CollectionPage,
    },
    CollectionsFailed(OpError),
    TracksLoading {
        collection_id: String,
        offset: u64,
    },
    TracksLoaded {
        collection_id: String,
        page: TrackPage,
    },
    TracksFailed {
        collection_id: String,
        error: OpError,
    },
    MatchLoading {
        track_id: String,
    },
    MatchLoaded {
        track_id: String,
        result: tuneport_core::AutoMatchResult,
    },
    MatchFailed {
        track_id: String,
        error: OpError,
    },
    SettingsSaved {
        config: Config,
    },
    SettingsSaveFailed {
        field: Option<String>,
        error: OpError,
    },
    Youtube(YoutubeUiState),
    BinariesUpdating(bool),
    Mcp(McpUiState),
    Art {
        url: String,
        bytes: Arc<[u8]>,
    },
}

/// UI-side handles to the background task: a command sender and the event
/// receiver drained by `AppState::poll`. Dropping the handle closes the
/// command channel and lets the task shut down.
pub struct BackendHandle {
    commands: mpsc::UnboundedSender<Command>,
    events: mpsc::UnboundedReceiver<BackendEvent>,
}

impl BackendHandle {
    /// Spawns the task against the production architecture paths.
    pub fn spawn(waker: Waker) -> Result<Self, String> {
        let paths = BackendPaths::production()?;
        Self::spawn_with(waker, paths)
    }

    /// Spawns the task against explicit paths (tests / scripted e2e).
    pub fn spawn_with(waker: Waker, paths: BackendPaths) -> Result<Self, String> {
        let runtime = Handle::try_current()
            .map_err(|_| "no Tokio runtime is active on the UI thread".to_owned())?;
        let (commands_tx, commands_rx) = mpsc::unbounded_channel::<Command>();
        let (events_tx, events_rx) = mpsc::unbounded_channel::<BackendEvent>();
        let sink = Sink {
            tx: events_tx,
            waker,
        };

        runtime.spawn(async move {
            tracing::info!("background service task started");
            run_service(paths, commands_rx, sink).await;
            tracing::info!("background service task stopped");
        });

        Ok(Self {
            commands: commands_tx,
            events: events_rx,
        })
    }

    /// Queues a command for the background task. Returns `false` when the task
    /// has stopped (channel closed).
    pub fn send(&self, command: Command) -> bool {
        self.commands.send(command).is_ok()
    }

    /// Non-blocking receive of the next backend event (used by `poll`).
    pub fn try_recv_event(&mut self) -> Option<BackendEvent> {
        self.events.try_recv().ok()
    }
}

#[derive(Clone)]
struct Sink {
    tx: mpsc::UnboundedSender<BackendEvent>,
    waker: Waker,
}

impl Sink {
    fn emit(&self, event: BackendEvent) {
        let _ = self.tx.send(event);
        self.wake();
    }

    fn wake(&self) {
        (self.waker)();
    }

    fn toast(&self, toast: Toast) {
        self.emit(BackendEvent::Toast(toast));
    }

    fn error(&self, error: &OpError) {
        self.toast(Toast::error(error));
    }
}

enum Internal {
    Progress(ProgressEvent),
    ProgressLagged,
    YoutubeReady(Arc<Youtube>),
    YoutubeFailed(OpError),
    BinariesChecked(Result<BinaryStatus, OpError>),
}

struct Service {
    paths: BackendPaths,
    sink: Sink,
    config: Config,
    queue: Queue,
    live_config: LiveConfig,
    mcp: TuneportMcp,
    mcp_bound: Option<BoundMcpServer>,
    mcp_state: McpUiState,
    spotify_slot: Arc<RwLock<Option<Arc<SpotifyClient>>>>,
    youtube_slot: Arc<RwLock<Option<Arc<Youtube>>>>,
    executor: Option<Arc<Executor>>,
    last_jobs: Vec<DownloadJob>,
    last_status: Option<ExecutorStatus>,
    force_status_refresh: bool,
    art_requested: HashSet<String>,
    http: reqwest::Client,
    internal_tx: mpsc::UnboundedSender<Internal>,
    youtube_initializing: bool,
    binaries_updating: bool,
}

async fn run_service(
    paths: BackendPaths,
    mut commands_rx: mpsc::UnboundedReceiver<Command>,
    sink: Sink,
) {
    let (internal_tx, mut internal_rx) = mpsc::unbounded_channel::<Internal>();
    let Some(mut service) = Service::build(paths, sink, internal_tx).await else {
        return;
    };
    let mut tick = tokio::time::interval(POLL_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            command = commands_rx.recv() => match command {
                Some(command) => service.handle_command(command).await,
                None => break,
            },
            internal = internal_rx.recv() => {
                if let Some(internal) = internal {
                    service.on_internal(internal);
                }
            }
            _ = tick.tick() => service.tick(),
        }
    }
    service.shutdown().await;
}

impl Service {
    async fn build(
        paths: BackendPaths,
        sink: Sink,
        internal_tx: mpsc::UnboundedSender<Internal>,
    ) -> Option<Self> {
        let config = match Config::load_from_path(&paths.config_path).await {
            Ok(config) => config,
            Err(error) => {
                sink.error(&OpError::new("Could not load config", error.to_string()));
                Config::default()
            }
        };
        sink.emit(BackendEvent::ConfigSynced(config.clone()));

        let store = match Store::open(&paths.db_path) {
            Ok(store) => store,
            Err(error) => {
                sink.error(&OpError::new(
                    "Could not open the library database",
                    error.to_string(),
                ));
                return None;
            }
        };
        let queue = match Queue::open(store, config.to_queue_config()) {
            Ok(queue) => queue,
            Err(error) => {
                sink.error(&OpError::new(
                    "Could not open the download queue",
                    error.to_string(),
                ));
                return None;
            }
        };

        // Publish jobs before any executor exists: the UI can see every
        // recovered/pending job before anything starts downloading.
        let last_jobs = match queue.list(JobFilter::All) {
            Ok(jobs) => jobs,
            Err(error) => {
                sink.error(&OpError::new("Could not load jobs", error.to_string()));
                Vec::new()
            }
        };
        sink.emit(BackendEvent::Jobs(last_jobs.clone()));

        let live_config = LiveConfig::new(McpConfig::from_queue_config(
            &queue.config(),
            &config.match_query_suffix,
        ));
        let mcp = TuneportMcp::new(queue.facade(), live_config.clone());
        let spotify_slot: Arc<RwLock<Option<Arc<SpotifyClient>>>> = Arc::new(RwLock::new(None));
        if !config.spotify_client_id.trim().is_empty() {
            match spotify_config_for(&config, &paths) {
                Ok(client_config) => match SpotifyClient::from_saved_token(client_config).await {
                    Ok(client) => {
                        let client = Arc::new(client);
                        *write_lock(&spotify_slot) = Some(client.clone());
                        mcp.set_spotify(client);
                        sink.emit(BackendEvent::Spotify(SpotifyState::Connected));
                    }
                    Err(CoreError::ReconnectRequired { .. }) => {
                        sink.emit(BackendEvent::Spotify(SpotifyState::NotConnected));
                    }
                    Err(error) => {
                        tracing::warn!(error = %error, "saved Spotify session could not be loaded");
                        sink.emit(BackendEvent::Spotify(SpotifyState::NotConnected));
                        sink.toast(Toast::warning(
                            "Spotify session needs attention",
                            Some("Reconnect Spotify from Settings to sign in again.".to_owned()),
                        ));
                    }
                },
                Err(_) => {
                    sink.emit(BackendEvent::Spotify(SpotifyState::NotConnected));
                }
            }
        }

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let mut service = Self {
            paths,
            sink,
            config,
            queue,
            live_config,
            mcp,
            mcp_bound: None,
            mcp_state: McpUiState::default(),
            spotify_slot,
            youtube_slot: Arc::new(RwLock::new(None)),
            executor: None,
            last_jobs,
            last_status: None,
            force_status_refresh: false,
            art_requested: HashSet::new(),
            http,
            internal_tx,
            youtube_initializing: false,
            binaries_updating: false,
        };

        service.start_mcp_at_startup().await;
        if let Some(client) = read_lock(&service.spotify_slot).clone() {
            service.spawn_collections(client, 0);
        }
        service.begin_youtube_setup();
        Some(service)
    }

    async fn start_mcp_at_startup(&mut self) {
        let desired = self.config.mcp_port;
        self.mcp_state = McpUiState {
            starting: true,
            endpoint: None,
            port: None,
            error: None,
        };
        self.sink.emit(BackendEvent::Mcp(self.mcp_state.clone()));
        match self.mcp.start(desired).await {
            Ok(bound) => {
                let port = bound.port();
                let endpoint = bound.endpoint_url().to_owned();
                if self.config.mcp_port != port {
                    self.config.mcp_port = port;
                    match self.config.save_to_path(&self.paths.config_path).await {
                        Ok(()) => self
                            .sink
                            .emit(BackendEvent::ConfigSynced(self.config.clone())),
                        Err(error) => self.sink.error(&OpError::new(
                            "Could not save the MCP port",
                            error.to_string(),
                        )),
                    }
                }
                if let Some(old) = self.mcp_bound.replace(bound) {
                    old.shutdown().await;
                }
                self.mcp_state = McpUiState {
                    starting: false,
                    endpoint: Some(endpoint),
                    port: Some(port),
                    error: None,
                };
                self.sink.emit(BackendEvent::Mcp(self.mcp_state.clone()));
            }
            Err(error) => {
                let op = OpError::new("Could not start the MCP server", error.to_string());
                self.sink.error(&op);
                self.mcp_state = McpUiState {
                    starting: false,
                    endpoint: None,
                    port: None,
                    error: Some(op),
                };
                self.sink.emit(BackendEvent::Mcp(self.mcp_state.clone()));
            }
        }
    }

    async fn handle_command(&mut self, command: Command) {
        match command {
            Command::Refresh => {
                self.force_status_refresh = true;
                self.refresh_jobs();
            }
            Command::FetchArt { urls } => self.fetch_art(urls),
            Command::ConnectSpotify => self.connect_spotify(),
            Command::LoadCollections { offset } => self.load_collections(offset),
            Command::LoadTracks {
                collection_id,
                offset,
            } => self.load_tracks(collection_id, offset),
            Command::MatchTrack { track } => self.match_track(track),
            Command::AutoMatchTracks { tracks } => self.auto_match_tracks(tracks),
            Command::ProposeDownloads { items, note } => self.propose_downloads(items, note),
            Command::ApproveJob { job_id } => self.approve_job(&job_id),
            Command::RejectJob { job_id, reason } => self.reject_job(&job_id, &reason),
            Command::SaveSettings { config } => self.save_settings(config).await,
            Command::UpdateBinaries => self.update_binaries(),
            Command::RetryYoutube => self.begin_youtube_setup(),
        }
    }

    fn on_internal(&mut self, internal: Internal) {
        match internal {
            Internal::Progress(event) => self.sink.emit(BackendEvent::Progress(event)),
            Internal::ProgressLagged => {
                // Broadcast lag: re-read the queue instead of trusting gaps.
                self.refresh_jobs();
            }
            Internal::YoutubeReady(youtube) => {
                self.youtube_initializing = false;
                let status = youtube.binary_status();
                *write_lock(&self.youtube_slot) = Some(youtube.clone());
                self.mcp.set_youtube(youtube.clone());
                self.sink
                    .emit(BackendEvent::Youtube(YoutubeUiState::Ready(status)));
                self.start_executor(youtube);
            }
            Internal::YoutubeFailed(error) => {
                self.youtube_initializing = false;
                self.sink
                    .emit(BackendEvent::Youtube(YoutubeUiState::Failed(error.clone())));
                self.sink.error(&error);
            }
            Internal::BinariesChecked(result) => {
                self.binaries_updating = false;
                self.sink.emit(BackendEvent::BinariesUpdating(false));
                match result {
                    Ok(status) => {
                        if matches!(
                            self.youtube_slot.read().map(|guard| guard.is_some()),
                            Ok(true)
                        ) {
                            self.sink
                                .emit(BackendEvent::Youtube(YoutubeUiState::Ready(status.clone())));
                        }
                        self.sink.toast(Toast::success(
                            "yt-dlp update check finished",
                            Some(format!(
                                "Managed binaries in {}.",
                                status.binaries_dir.display()
                            )),
                        ));
                    }
                    Err(error) => self.sink.error(&error),
                }
            }
        }
    }

    fn begin_youtube_setup(&mut self) {
        if self.youtube_initializing || read_lock(&self.youtube_slot).is_some() {
            return;
        }
        self.youtube_initializing = true;
        self.sink
            .emit(BackendEvent::Youtube(YoutubeUiState::Initializing));
        let paths = self.paths.clone();
        let internal = self.internal_tx.clone();
        let sink = self.sink.clone();
        tokio::spawn(async move {
            let result =
                Youtube::with_auto_binaries(paths.binaries_dir.clone(), paths.youtube_output_dir())
                    .await;
            match result {
                Ok(youtube) => {
                    let _ = internal.send(Internal::YoutubeReady(Arc::new(youtube)));
                }
                Err(error) => {
                    let _ = internal.send(Internal::YoutubeFailed(OpError::new(
                        "Could not set up yt-dlp and ffmpeg",
                        error.to_string(),
                    )));
                }
            }
            sink.wake();
        });
    }

    fn start_executor(&mut self, youtube: Arc<Youtube>) {
        if self.executor.is_some() {
            return;
        }
        let downloader: Arc<dyn Downloader> = youtube;
        let executor = Arc::new(Executor::new(self.queue.clone(), downloader));
        let mut progress = executor.subscribe();
        let internal = self.internal_tx.clone();
        tokio::spawn(async move {
            loop {
                match progress.recv().await {
                    Ok(event) => {
                        if internal.send(Internal::Progress(event)).is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if internal.send(Internal::ProgressLagged).is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        match executor.start() {
            Ok(_handle) => {
                self.executor = Some(executor);
                self.force_status_refresh = true;
            }
            Err(error) => self.sink.error(&OpError::new(
                "Could not start the download executor",
                error.to_string(),
            )),
        }
    }

    fn tick(&mut self) {
        // Always re-read jobs: external queue changes (MCP `queue_downloads`
        // through the shared `QueueFacade`) and executor transitions both
        // have to reach the UI without a command from this thread. `list`
        // emits only when the snapshot actually changed.
        self.refresh_jobs();
        let has_live = self
            .last_jobs
            .iter()
            .any(|job| matches!(job.state, JobState::Queued | JobState::Active));
        let has_queued = self
            .last_jobs
            .iter()
            .any(|job| matches!(job.state, JobState::Queued));
        if let Some(executor) = self.executor.clone() {
            if self.force_status_refresh || has_live || has_queued {
                self.force_status_refresh = false;
                match executor.status() {
                    Ok(status) => {
                        let next = Some(status);
                        if self.last_status != next {
                            self.last_status = next.clone();
                            self.sink.emit(BackendEvent::RateStatus(next));
                        }
                    }
                    Err(error) => {
                        tracing::warn!(error = %error, "could not read executor status");
                    }
                }
            } else if self.last_status.take().is_some() {
                self.sink.emit(BackendEvent::RateStatus(None));
            }
        }
    }

    fn refresh_jobs(&mut self) {
        match self.queue.list(JobFilter::All) {
            Ok(jobs) => {
                if jobs != self.last_jobs {
                    self.last_jobs = jobs.clone();
                    self.sink.emit(BackendEvent::Jobs(jobs));
                }
            }
            Err(error) => tracing::warn!(error = %error, "could not refresh jobs"),
        }
    }

    fn job_label(&self, job_id: &str) -> String {
        self.last_jobs
            .iter()
            .find(|job| job.id == job_id)
            .map(|job| format!("“{} — {}”", job.artist_name, job.track_name))
            .unwrap_or_else(|| "The download".to_owned())
    }

    fn fetch_art(&mut self, urls: Vec<String>) {
        for url in urls {
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                continue;
            }
            if !self.art_requested.insert(url.clone()) {
                continue;
            }
            let http = self.http.clone();
            let sink = self.sink.clone();
            tokio::spawn(async move {
                match fetch_art_bytes(&http, &url).await {
                    Ok(bytes) => sink.emit(BackendEvent::Art { url, bytes }),
                    Err(_) => tracing::debug!("album art fetch failed; placeholder stays"),
                }
            });
        }
    }

    fn connect_spotify(&mut self) {
        let client_config = match spotify_config_for(&self.config, &self.paths) {
            Ok(config) => config,
            Err(error) => {
                self.sink.error(&error);
                return;
            }
        };
        self.sink
            .emit(BackendEvent::Spotify(SpotifyState::Connecting));
        let sink = self.sink.clone();
        let slot = self.spotify_slot.clone();
        let mcp = self.mcp.clone();
        tokio::spawn(async move {
            match SpotifyClient::authorize(client_config).await {
                Ok(client) => {
                    let client = Arc::new(client);
                    *write_lock(&slot) = Some(client.clone());
                    mcp.set_spotify(client.clone());
                    sink.emit(BackendEvent::Spotify(SpotifyState::Connected));
                    sink.toast(Toast::success("Spotify connected", None));
                    spawn_collections(client, 0, sink);
                }
                Err(error) => {
                    *write_lock(&slot) = None;
                    sink.emit(BackendEvent::Spotify(SpotifyState::NotConnected));
                    sink.error(&OpError::new(
                        "Could not connect Spotify",
                        error.to_string(),
                    ));
                }
            }
        });
    }

    fn spawn_collections(&self, client: Arc<SpotifyClient>, offset: u64) {
        spawn_collections(client, offset, self.sink.clone());
    }

    fn load_collections(&mut self, offset: u64) {
        let Some(client) = read_lock(&self.spotify_slot).clone() else {
            self.sink.emit(BackendEvent::CollectionsFailed(OpError::new(
                "Could not load collections",
                "Spotify is not connected.",
            )));
            return;
        };
        spawn_collections(client, offset, self.sink.clone());
    }

    fn load_tracks(&mut self, collection_id: String, offset: u64) {
        let Some(client) = read_lock(&self.spotify_slot).clone() else {
            self.sink.emit(BackendEvent::TracksFailed {
                collection_id,
                error: OpError::new("Could not load tracks", "Spotify is not connected."),
            });
            return;
        };
        let sink = self.sink.clone();
        sink.emit(BackendEvent::TracksLoading {
            collection_id: collection_id.clone(),
            offset,
        });
        tokio::spawn(async move {
            match client
                .collection_tracks(&collection_id, TRACK_PAGE_SIZE, offset)
                .await
            {
                Ok(page) => sink.emit(BackendEvent::TracksLoaded {
                    collection_id,
                    page,
                }),
                Err(error) => sink.emit(BackendEvent::TracksFailed {
                    collection_id,
                    error: OpError::new("Could not load tracks", error.to_string()),
                }),
            }
        });
    }

    fn match_options(&self) -> MatchOptions {
        MatchOptions {
            limit: DEFAULT_MATCH_SEARCH_LIMIT,
            confidence_floor: self.config.confidence_floor,
            match_query_suffix: self.config.match_query_suffix.clone(),
        }
    }

    fn match_track(&mut self, track: Track) {
        let track_id = track.id.clone();
        let Some(youtube) = read_lock(&self.youtube_slot).clone() else {
            let error = OpError::new(
                format!("Could not match “{}”", track.name),
                "YouTube is not ready yet. Check yt-dlp in Settings and try again.",
            );
            self.sink
                .emit(BackendEvent::MatchFailed { track_id, error });
            return;
        };
        let options = self.match_options();
        let sink = self.sink.clone();
        sink.emit(BackendEvent::MatchLoading {
            track_id: track_id.clone(),
        });
        tokio::spawn(async move {
            match auto_match_track(&track, &youtube, &options).await {
                Ok(result) => sink.emit(BackendEvent::MatchLoaded { track_id, result }),
                Err(error) => sink.emit(BackendEvent::MatchFailed {
                    track_id,
                    error: OpError::new(
                        format!("Could not match “{}”", track.name),
                        error.to_string(),
                    ),
                }),
            }
        });
    }

    fn auto_match_tracks(&mut self, tracks: Vec<Track>) {
        let Some(youtube) = read_lock(&self.youtube_slot).clone() else {
            for track in tracks {
                self.sink.emit(BackendEvent::MatchFailed {
                    track_id: track.id,
                    error: OpError::new(
                        format!("Could not match “{}”", track.name),
                        "YouTube is not ready yet. Check yt-dlp in Settings and try again.",
                    ),
                });
            }
            return;
        };
        let options = self.match_options();
        let sink = self.sink.clone();
        tokio::spawn(async move {
            for track in tracks {
                let track_id = track.id.clone();
                sink.emit(BackendEvent::MatchLoading {
                    track_id: track_id.clone(),
                });
                match auto_match_track(&track, &youtube, &options).await {
                    Ok(result) => sink.emit(BackendEvent::MatchLoaded { track_id, result }),
                    Err(error) => sink.emit(BackendEvent::MatchFailed {
                        track_id,
                        error: OpError::new(
                            format!("Could not match “{}”", track.name),
                            error.to_string(),
                        ),
                    }),
                }
            }
        });
    }

    fn propose_downloads(&mut self, items: Vec<ProposedItem>, note: Option<String>) {
        let labels: Vec<(String, String)> = items
            .iter()
            .map(|item| (item.artist_name.clone(), item.track_name.clone()))
            .collect();
        match self.queue.propose(items, Initiator::Human, note) {
            Ok(outcomes) => {
                let toast = proposal_toast(&labels, &outcomes);
                self.force_status_refresh = true;
                self.refresh_jobs();
                self.sink.toast(toast);
            }
            Err(error) => self.sink.error(&OpError::new(
                "Could not queue downloads",
                error.to_string(),
            )),
        }
    }

    fn approve_job(&mut self, job_id: &str) {
        let label = self.job_label(job_id);
        match self.queue.approve(job_id) {
            Ok(()) => {
                self.force_status_refresh = true;
                self.refresh_jobs();
                self.sink.toast(Toast::success(
                    "Download approved",
                    Some(format!("{label} is queued.")),
                ));
            }
            Err(error) => self.sink.error(&OpError::new(
                "Could not approve download",
                error.to_string(),
            )),
        }
    }

    fn reject_job(&mut self, job_id: &str, reason: &str) {
        let reason = reason.trim();
        if reason.is_empty() {
            self.sink.error(&OpError::new(
                "Could not reject download",
                "A rejection reason is required.",
            ));
            return;
        }
        let label = self.job_label(job_id);
        match self.queue.reject(job_id, reason) {
            Ok(()) => {
                self.refresh_jobs();
                self.sink.toast(Toast::success(
                    "Download rejected",
                    Some(format!("{label}: {reason}")),
                ));
            }
            Err(error) => self.sink.error(&OpError::new(
                "Could not reject download",
                error.to_string(),
            )),
        }
    }

    async fn save_settings(&mut self, new_config: Config) {
        if let Err(error) = new_config.validate() {
            let (field, detail) = config_error_parts(&error);
            let op = OpError::new("Could not save settings", detail);
            self.sink.emit(BackendEvent::SettingsSaveFailed {
                field,
                error: op.clone(),
            });
            self.sink.error(&op);
            return;
        }

        let desired_port = new_config.mcp_port;
        let had_bound = self.mcp_bound.is_some();
        let current_port = self.mcp_state.port;
        let need_rebind = !had_bound || current_port != Some(desired_port);
        let mut persisted = new_config;
        let mut new_bound: Option<BoundMcpServer> = None;
        let mut mcp_start_error: Option<OpError> = None;

        if need_rebind {
            match self.mcp.start(desired_port).await {
                Ok(bound) => {
                    persisted.mcp_port = bound.port();
                    new_bound = Some(bound);
                }
                Err(error) => {
                    let op = OpError::new("Could not start the MCP server", error.to_string());
                    if had_bound {
                        // Keep the existing server and reject the port change.
                        self.sink.emit(BackendEvent::SettingsSaveFailed {
                            field: Some("mcp_port".to_owned()),
                            error: op.clone(),
                        });
                        self.sink.error(&op);
                        return;
                    }
                    mcp_start_error = Some(op);
                    persisted.mcp_port = desired_port;
                }
            }
        } else if let Some(port) = current_port {
            persisted.mcp_port = port;
        }

        if let Err(error) = persisted.save_to_path(&self.paths.config_path).await {
            if let Some(bound) = new_bound {
                bound.shutdown().await;
            }
            let (field, detail) = config_error_parts(&error);
            let op = OpError::new("Could not save settings", detail);
            self.sink.emit(BackendEvent::SettingsSaveFailed {
                field,
                error: op.clone(),
            });
            self.sink.error(&op);
            return;
        }

        if let Err(error) = self.queue.reconfigure(persisted.to_queue_config()) {
            if let Some(bound) = new_bound {
                bound.shutdown().await;
            }
            let (field, detail) = config_error_parts(&error);
            let op = OpError::new("Could not apply settings", detail);
            self.sink.emit(BackendEvent::SettingsSaveFailed {
                field,
                error: op.clone(),
            });
            self.sink.error(&op);
            return;
        }

        let mcp_config =
            McpConfig::from_queue_config(&self.queue.config(), &persisted.match_query_suffix);
        self.live_config.update(|config| *config = mcp_config);

        if let Some(bound) = new_bound {
            let port = bound.port();
            let endpoint = bound.endpoint_url().to_owned();
            if let Some(old) = self.mcp_bound.replace(bound) {
                old.shutdown().await;
            }
            self.mcp_state = McpUiState {
                starting: false,
                endpoint: Some(endpoint),
                port: Some(port),
                error: None,
            };
            self.sink.emit(BackendEvent::Mcp(self.mcp_state.clone()));
        } else if let Some(error) = mcp_start_error {
            self.mcp_state = McpUiState {
                starting: false,
                endpoint: None,
                port: None,
                error: Some(error.clone()),
            };
            self.sink.emit(BackendEvent::Mcp(self.mcp_state.clone()));
            self.sink.error(&error);
        }

        self.config = persisted.clone();
        self.force_status_refresh = true;
        self.sink
            .emit(BackendEvent::SettingsSaved { config: persisted });
        self.sink.toast(Toast::success(
            "Settings saved",
            Some("Applied to config.toml and the running queue.".to_owned()),
        ));
    }

    fn update_binaries(&mut self) {
        if self.binaries_updating {
            return;
        }
        let Some(youtube) = read_lock(&self.youtube_slot).clone() else {
            self.sink.error(&OpError::new(
                "Could not check for yt-dlp updates",
                "YouTube binaries are not ready yet.",
            ));
            return;
        };
        self.binaries_updating = true;
        self.sink.emit(BackendEvent::BinariesUpdating(true));
        let internal = self.internal_tx.clone();
        let sink = self.sink.clone();
        tokio::spawn(async move {
            let result = match youtube.update_binaries().await {
                Ok(()) => Ok(youtube.binary_status()),
                Err(error) => Err(OpError::new(
                    "Could not check for yt-dlp updates",
                    error.to_string(),
                )),
            };
            let _ = internal.send(Internal::BinariesChecked(result));
            sink.wake();
        });
    }

    async fn shutdown(&mut self) {
        if let Some(executor) = self.executor.take() {
            executor.shutdown();
        }
        if let Some(bound) = self.mcp_bound.take() {
            bound.shutdown().await;
        }
    }
}

fn spotify_config_for(
    config: &Config,
    paths: &BackendPaths,
) -> Result<SpotifyClientConfig, OpError> {
    let client_id = config.spotify_client_id.trim();
    if client_id.is_empty() {
        return Err(OpError::new(
            "Could not connect Spotify",
            "Add a Spotify client ID in Settings first.",
        ));
    }
    Ok(SpotifyClientConfig {
        client_id: client_id.to_owned(),
        redirect_uri: config.spotify_redirect_uri.trim().to_owned(),
        token_endpoint: TOKEN_ENDPOINT.to_owned(),
        api_base_url: API_BASE_URL.to_owned(),
        token_file: paths.token_file.clone(),
    })
}

fn spawn_collections(client: Arc<SpotifyClient>, offset: u64, sink: Sink) {
    sink.emit(BackendEvent::CollectionsLoading { offset });
    tokio::spawn(async move {
        match client.collections(COLLECTIONS_PAGE_SIZE, offset).await {
            Ok(page) => sink.emit(BackendEvent::CollectionsLoaded { page }),
            Err(error) => sink.emit(BackendEvent::CollectionsFailed(OpError::new(
                "Could not load collections",
                error.to_string(),
            ))),
        }
    });
}

fn config_error_parts(error: &CoreError) -> (Option<String>, String) {
    match error {
        CoreError::InvalidQueueConfig { field, detail } => {
            (Some((*field).to_owned()), format!("{field} {detail}"))
        }
        CoreError::ConfigInvalid { field, detail, .. } => {
            (Some((*field).to_owned()), format!("{field} {detail}"))
        }
        other => (None, other.to_string()),
    }
}

fn approval_label(reason: ApprovalReason) -> &'static str {
    match reason {
        ApprovalReason::BatchOverLimit => "batch over limit",
        ApprovalReason::ConfidenceBelowFloor => "below confidence floor",
    }
}

fn proposal_toast(labels: &[(String, String)], outcomes: &[ProposalOutcome]) -> Toast {
    let mut queued = 0usize;
    let mut pending = 0usize;
    let mut completed = 0usize;
    let mut lines = Vec::new();
    for ((artist, title), outcome) in labels.iter().zip(outcomes) {
        match outcome {
            ProposalOutcome::Queued { .. } => {
                queued += 1;
                lines.push(format!("“{artist} — {title}” queued"));
            }
            ProposalOutcome::PendingApproval { reason, .. } => {
                pending += 1;
                lines.push(format!(
                    "“{artist} — {title}” needs approval ({})",
                    approval_label(*reason)
                ));
            }
            ProposalOutcome::Completed { .. } => {
                completed += 1;
                lines.push(format!("“{artist} — {title}” is already saved"));
            }
        }
    }
    let title = match (queued, pending, completed) {
        (q, 0, 0) if q > 0 => format!("Queued {q} download{}", if q == 1 { "" } else { "s" }),
        (0, p, 0) if p > 0 => {
            if p == 1 {
                "Waiting for your approval".to_owned()
            } else {
                format!("{p} downloads need approval")
            }
        }
        (0, 0, c) if c > 0 => {
            if c == 1 {
                "Already in your library".to_owned()
            } else {
                format!("{c} already in your library")
            }
        }
        (0, 0, 0) => "Nothing to queue".to_owned(),
        (q, p, c) => format!("{q} queued · {p} need approval · {c} saved"),
    };
    let detail = if lines.is_empty() {
        None
    } else if lines.len() <= 2 {
        Some(lines.join(" "))
    } else {
        let head = lines[..2].join(" ");
        Some(format!("{head} (+{} more)", lines.len() - 2))
    };
    let tone = if pending > 0 {
        ToastTone::Warning
    } else {
        ToastTone::Success
    };
    Toast {
        tone,
        title,
        detail,
    }
}

async fn fetch_art_bytes(http: &reqwest::Client, url: &str) -> Result<Arc<[u8]>, String> {
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|length| length as usize > MAX_ART_BYTES)
    {
        return Err("image too large".to_owned());
    }
    let bytes = response.bytes().await.map_err(|error| error.to_string())?;
    if bytes.is_empty() {
        return Err("empty image".to_owned());
    }
    if bytes.len() > MAX_ART_BYTES {
        return Err("image too large".to_owned());
    }
    Ok(Arc::from(bytes.to_vec()))
}

fn read_lock<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write_lock<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuneport_core::{ApprovalReason, ProposedItem};

    fn proposed(video_id: &str, title: &str, confidence: Option<u8>) -> ProposedItem {
        ProposedItem {
            video_id: video_id.to_owned(),
            track_name: title.to_owned(),
            artist_name: "Mira Vale".to_owned(),
            all_artists: vec!["Mira Vale".to_owned()],
            use_artist_in_filename: true,
            confidence,
        }
    }

    fn test_service(root: &Path) -> (Service, mpsc::UnboundedReceiver<BackendEvent>) {
        let paths = BackendPaths::for_test_root(root);
        let config = Config {
            music_dir: root.join("music"),
            confidence_floor: 60,
            max_auto_batch: 5,
            hourly_download_cap: 50,
            concurrent_downloads: 2,
            match_query_suffix: "autogenerated".to_owned(),
            spotify_client_id: String::new(),
            spotify_redirect_uri: "http://127.0.0.1:8765/callback".to_owned(),
            mcp_port: 0,
        };
        let store = Store::open(&paths.db_path).expect("open store");
        let queue = Queue::open(store, config.to_queue_config()).expect("open queue");
        let live_config = LiveConfig::new(McpConfig::from_queue_config(
            &queue.config(),
            &config.match_query_suffix,
        ));
        let mcp = TuneportMcp::new(queue.facade(), live_config.clone());
        let (tx, rx) = mpsc::unbounded_channel();
        let (internal_tx, _internal_rx) = mpsc::unbounded_channel();
        let service = Service {
            paths,
            sink: Sink {
                tx,
                waker: Arc::new(|| {}),
            },
            config,
            queue,
            live_config,
            mcp,
            mcp_bound: None,
            mcp_state: McpUiState::default(),
            spotify_slot: Arc::new(RwLock::new(None)),
            youtube_slot: Arc::new(RwLock::new(None)),
            executor: None,
            last_jobs: Vec::new(),
            last_status: None,
            force_status_refresh: false,
            art_requested: HashSet::new(),
            http: reqwest::Client::new(),
            internal_tx,
            youtube_initializing: false,
            binaries_updating: false,
        };
        (service, rx)
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<BackendEvent>) -> Vec<BackendEvent> {
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        events
    }

    #[tokio::test]
    async fn save_settings_persists_validates_reconfigures_and_updates_live_mcp_config() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut service, mut rx) = test_service(dir.path());

        let mut next = service.config.clone();
        next.confidence_floor = 72;
        next.max_auto_batch = 4;
        next.hourly_download_cap = 20;
        next.concurrent_downloads = 1;
        next.match_query_suffix = "official audio".to_owned();
        service.save_settings(next.clone()).await;

        let saved = Config::load_from_path(&service.paths.config_path)
            .await
            .expect("saved config loads");
        assert_eq!(saved.confidence_floor, 72);
        assert_eq!(saved.max_auto_batch, 4);
        assert_eq!(saved.hourly_download_cap, 20);
        assert_eq!(saved.concurrent_downloads, 1);
        assert_eq!(saved.match_query_suffix, "official audio");
        assert_ne!(saved.mcp_port, 0, "auto-assigned MCP port is persisted");

        assert_eq!(service.queue.config().confidence_floor, 72);
        assert_eq!(service.queue.config().hourly_download_cap, 20);
        let live = service.live_config.snapshot();
        assert_eq!(live.confidence_floor, 72);
        assert_eq!(live.hourly_download_cap, 20);
        assert_eq!(live.concurrent_downloads, 1);
        assert_eq!(live.match_query_suffix, "official audio");

        let events = drain(&mut rx);
        assert!(events.iter().any(|event| matches!(
            event,
            BackendEvent::SettingsSaved { config } if config.mcp_port == saved.mcp_port
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            BackendEvent::Mcp(state) if state.endpoint.is_some() && state.port == Some(saved.mcp_port)
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            BackendEvent::Toast(Toast { tone: ToastTone::Success, title, .. }) if title == "Settings saved"
        )));

        // Invalid value: core validation rejects and names the field; nothing changes.
        let mut bad = service.config.clone();
        bad.confidence_floor = 120;
        service.save_settings(bad).await;
        let events = drain(&mut rx);
        assert!(events.iter().any(|event| matches!(
            event,
            BackendEvent::SettingsSaveFailed { field: Some(field), .. } if field == "confidence_floor"
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            BackendEvent::Toast(Toast { tone: ToastTone::Error, title, detail: Some(detail) })
                if title == "Could not save settings" && detail.contains("confidence_floor")
        )));
        let unchanged = Config::load_from_path(&service.paths.config_path)
            .await
            .expect("config still loads");
        assert_eq!(unchanged, saved);
        assert_eq!(service.queue.config().confidence_floor, 72);
        assert_eq!(service.live_config.snapshot().confidence_floor, 72);

        service.shutdown().await;
    }

    #[tokio::test]
    async fn changing_mcp_port_rebinds_persists_and_replaces_the_bound_server() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut service, mut rx) = test_service(dir.path());
        let mut first = service.config.clone();
        first.confidence_floor = 64;
        service.save_settings(first).await;
        let first_saved = Config::load_from_path(&service.paths.config_path)
            .await
            .expect("first save");
        let first_port = first_saved.mcp_port;
        assert_ne!(first_port, 0);
        let first_endpoint = service
            .mcp_state
            .endpoint
            .clone()
            .expect("first endpoint bound");
        let _ = drain(&mut rx);

        // Saving port 0 again asks the backend to auto-assign a fresh port.
        // The old server is still bound while the new one binds, so the OS
        // cannot hand back the same port.
        let mut second = service.config.clone();
        second.mcp_port = 0;
        service.save_settings(second).await;
        let events = drain(&mut rx);
        let saved_event = events
            .iter()
            .find_map(|event| match event {
                BackendEvent::SettingsSaved { config } => Some(config.clone()),
                _ => None,
            })
            .expect("second SettingsSaved");
        assert_ne!(saved_event.mcp_port, 0);
        assert_ne!(saved_event.mcp_port, first_port);
        assert_eq!(saved_event.confidence_floor, 64);
        let reloaded = Config::load_from_path(&service.paths.config_path)
            .await
            .expect("reload after port change");
        assert_eq!(reloaded.mcp_port, saved_event.mcp_port);
        let mcp_event = events
            .iter()
            .rev()
            .find_map(|event| match event {
                BackendEvent::Mcp(state) => Some(state.clone()),
                _ => None,
            })
            .expect("MCP state event after rebind");
        assert_eq!(mcp_event.port, Some(saved_event.mcp_port));
        assert!(mcp_event.endpoint.is_some());
        assert_ne!(mcp_event.endpoint.as_deref(), Some(first_endpoint.as_str()));
        assert!(events.iter().any(|event| matches!(
            event,
            BackendEvent::Toast(Toast { tone: ToastTone::Success, title, .. }) if title == "Settings saved"
        )));

        service.shutdown().await;
    }

    #[tokio::test]
    async fn approval_actions_go_through_the_human_queue_and_emit_snapshots_and_toasts() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut service, mut rx) = test_service(dir.path());
        service.refresh_jobs();
        let _ = drain(&mut rx);

        let items: Vec<ProposedItem> = (0..6)
            .map(|i| proposed(&format!("BatchItem0{i}"), &format!("Track {i}"), Some(88)))
            .collect();
        service.propose_downloads(items, Some("agent batch".to_owned()));
        let events = drain(&mut rx);
        let jobs = events
            .iter()
            .find_map(|event| match event {
                BackendEvent::Jobs(jobs) => Some(jobs.clone()),
                _ => None,
            })
            .expect("jobs snapshot after propose");
        assert_eq!(jobs.len(), 6);
        assert!(
            jobs.iter()
                .all(|job| matches!(job.state, JobState::PendingApproval))
        );
        assert!(jobs.iter().all(|job| job.requested_by == Initiator::Human));
        assert!(
            jobs.iter()
                .all(|job| job.approval_reason == Some(ApprovalReason::BatchOverLimit))
        );
        assert!(events.iter().any(|event| matches!(
            event,
            BackendEvent::Toast(Toast { tone: ToastTone::Warning, title, .. }) if title == "6 downloads need approval"
        )));

        let first = jobs[0].id.clone();
        let second = jobs[1].id.clone();
        service.approve_job(&first);
        let events = drain(&mut rx);
        let jobs_after = events
            .iter()
            .find_map(|event| match event {
                BackendEvent::Jobs(jobs) => Some(jobs.clone()),
                _ => None,
            })
            .expect("jobs snapshot after approve");
        assert!(matches!(
            jobs_after
                .iter()
                .find(|job| job.id == first)
                .map(|job| &job.state),
            Some(JobState::Queued)
        ));
        assert!(events.iter().any(|event| matches!(
            event,
            BackendEvent::Toast(Toast { tone: ToastTone::Success, title, .. }) if title == "Download approved"
        )));

        // Empty reason is rejected before touching the queue.
        service.reject_job(&second, "   ");
        let events = drain(&mut rx);
        assert!(events.iter().any(|event| matches!(
            event,
            BackendEvent::Toast(Toast { tone: ToastTone::Error, title, .. }) if title == "Could not reject download"
        )));
        assert!(
            service.queue.list(JobFilter::Id(second.clone())).unwrap()[0].state
                == JobState::PendingApproval
        );

        service.reject_job(&second, "Live version, not the studio track");
        let events = drain(&mut rx);
        let jobs_after = events
            .iter()
            .find_map(|event| match event {
                BackendEvent::Jobs(jobs) => Some(jobs.clone()),
                _ => None,
            })
            .expect("jobs snapshot after reject");
        assert!(matches!(
            jobs_after
                .iter()
                .find(|job| job.id == second)
                .map(|job| &job.state),
            Some(JobState::Rejected { reason }) if reason == "Live version, not the studio track"
        ));
        assert!(events.iter().any(|event| matches!(
            event,
            BackendEvent::Toast(Toast { tone: ToastTone::Success, title, .. }) if title == "Download rejected"
        )));
    }

    #[tokio::test]
    async fn approval_errors_carry_operation_context() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut service, mut rx) = test_service(dir.path());
        service.approve_job("does-not-exist");
        let events = drain(&mut rx);
        assert!(events.iter().any(|event| matches!(
            event,
            BackendEvent::Toast(Toast { tone: ToastTone::Error, title, detail: Some(detail) })
                if title == "Could not approve download" && detail.contains("does-not-exist")
        )));
    }

    #[tokio::test]
    async fn tick_publishes_external_agent_proposals_from_the_mcp_facade() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut service, mut rx) = test_service(dir.path());
        service.refresh_jobs();
        let _ = drain(&mut rx);

        let facade = service.queue.facade();
        let items: Vec<ProposedItem> = (0..6)
            .map(|index| {
                proposed(
                    &format!("McpAgent0{index}"),
                    &format!("Agent Track {index}"),
                    Some(90),
                )
            })
            .collect();
        let outcomes = facade
            .propose(items, Initiator::Agent, Some("MCP batch note".to_owned()))
            .expect("external agent proposal");
        assert_eq!(outcomes.len(), 6);
        assert!(outcomes.iter().all(|outcome| matches!(
            outcome,
            ProposalOutcome::PendingApproval {
                reason: ApprovalReason::BatchOverLimit,
                ..
            }
        )));

        // No command from the UI: the periodic tick must surface the external
        // agent proposal in the approval inbox.
        service.tick();
        let events = drain(&mut rx);
        let jobs = events
            .iter()
            .find_map(|event| match event {
                BackendEvent::Jobs(jobs) => Some(jobs.clone()),
                _ => None,
            })
            .expect("jobs snapshot from tick");
        assert_eq!(jobs.len(), 6);
        assert!(
            jobs.iter()
                .all(|job| matches!(job.state, JobState::PendingApproval))
        );
        assert!(jobs.iter().all(|job| job.requested_by == Initiator::Agent));
        assert!(
            jobs.iter()
                .all(|job| job.note.as_deref() == Some("MCP batch note"))
        );
        assert!(
            jobs.iter()
                .all(|job| job.approval_reason == Some(ApprovalReason::BatchOverLimit))
        );
    }

    #[tokio::test]
    async fn backend_task_startup_snapshots_jobs_first_then_services_and_round_trips_settings() {
        let dir = tempfile::tempdir().expect("temp dir");
        let paths = BackendPaths::for_test_root(dir.path());
        std::fs::create_dir_all(&paths.binaries_dir).expect("bin dir");
        for name in ["yt-dlp", "yt-dlp.exe", "ffmpeg", "ffmpeg.exe"] {
            std::fs::write(paths.binaries_dir.join(name), b"dummy").expect("dummy binary");
        }
        let initial = Config {
            music_dir: dir.path().join("music"),
            ..Config::default()
        };
        initial
            .save_to_path(&paths.config_path)
            .await
            .expect("save initial config");

        let mut handle =
            BackendHandle::spawn_with(Arc::new(|| {}), paths.clone()).expect("spawn backend");
        let mut events = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let mut youtube_ready = false;
        let mut mcp_ready = false;
        while tokio::time::Instant::now() < deadline && !(youtube_ready && mcp_ready) {
            while let Some(event) = handle.try_recv_event() {
                if matches!(event, BackendEvent::Youtube(YoutubeUiState::Ready(_))) {
                    youtube_ready = true;
                }
                if matches!(&event, BackendEvent::Mcp(state) if state.endpoint.is_some()) {
                    mcp_ready = true;
                }
                events.push(event);
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(mcp_ready, "MCP server never became ready: {events:?}");
        assert!(youtube_ready, "YouTube setup never completed: {events:?}");
        assert!(
            matches!(events.first(), Some(BackendEvent::ConfigSynced(_))),
            "first event should carry loaded config: {events:?}"
        );
        assert!(
            matches!(events.get(1), Some(BackendEvent::Jobs(jobs)) if jobs.is_empty()),
            "jobs snapshot must be published before services start: {events:?}"
        );

        let saved = Config::load_from_path(&paths.config_path)
            .await
            .expect("load persisted config");
        assert_ne!(
            saved.mcp_port, 0,
            "auto-assigned MCP port persists on startup"
        );

        let mut next = saved.clone();
        next.confidence_floor = 71;
        assert!(handle.send(Command::SaveSettings { config: next }));
        let mut saved_event = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline && saved_event.is_none() {
            while let Some(event) = handle.try_recv_event() {
                if let BackendEvent::SettingsSaved { config } = event {
                    saved_event = Some(config);
                }
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let saved_event = saved_event.expect("SettingsSaved event");
        assert_eq!(saved_event.confidence_floor, 71);
        let reloaded = Config::load_from_path(&paths.config_path)
            .await
            .expect("reload saved config");
        assert_eq!(reloaded.confidence_floor, 71);
        assert_eq!(reloaded.mcp_port, saved.mcp_port);

        drop(handle);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[test]
    fn proposal_toast_reports_gates_and_dedupe_outcomes() {
        let labels = vec![
            ("Mira Vale".to_owned(), "Low Tide".to_owned()),
            ("Mira Vale".to_owned(), "Paper Lanterns".to_owned()),
        ];
        let toast = proposal_toast(
            &labels,
            &[
                ProposalOutcome::Queued { job_id: "a".into() },
                ProposalOutcome::PendingApproval {
                    job_id: "b".into(),
                    reason: ApprovalReason::ConfidenceBelowFloor,
                },
            ],
        );
        assert_eq!(toast.tone, ToastTone::Warning);
        assert_eq!(toast.title, "1 queued · 1 need approval · 0 saved");
        assert!(
            toast
                .detail
                .as_deref()
                .unwrap()
                .contains("below confidence floor")
        );
    }
}
