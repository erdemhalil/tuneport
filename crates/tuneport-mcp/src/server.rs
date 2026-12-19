//! Streamable-HTTP MCP server (`127.0.0.1:{port}/mcp`) and shared server
//! context.
//!
//! The server only ever receives a [`QueueFacade`] (propose + list). It has
//! no `Queue` and no approve/reject access: human approval lives exclusively
//! in the app UI (`specs/05-queue.md` gate 6, `specs/06-mcp.md`).

use std::collections::HashSet;
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Router;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tuneport_core::spotify::{MAX_PLAYLISTS_LIMIT, SpotifyClient};
use tuneport_core::youtube::{SearchResult, Youtube};
use tuneport_core::{
    Collection, CollectionKind, DownloadJob, Initiator, JobFilter, JobState, MatchCandidate,
    QueueFacade, Track, TrackPage, build_match_query, score_search_results,
};

use crate::config::{LiveConfig, McpConfig};
use crate::error::{Error, Result as McpResult, ToolError};
use crate::wire::{
    GET_LIMITS_DESCRIPTION, JOB_STATUS_DESCRIPTION, JobStatusRequest, JobStatusResponse,
    LIST_COLLECTIONS_DESCRIPTION, LIST_TRACKS_DESCRIPTION, LimitsResponse, ListTracksRequest,
    ListTracksResponse, MATCH_TRACK_DESCRIPTION, MatchTrackRequest, ProposalOutcomesResponse,
    QUEUE_DOWNLOADS_DESCRIPTION, QueueDownloadsRequest, SEARCH_YOUTUBE_DESCRIPTION,
    SearchYoutubeRequest,
};

/// Minimal search seam over YouTube.
///
/// Production wraps the real [`Youtube`] client; the crate-internal test
/// contract uses a recorded fixture so the server contract test runs without
/// network. Kept crate-private so no extra public abstraction sits over the
/// yt-dlp wrapper.
pub(crate) trait VideoSearch: Send + Sync {
    /// Search YouTube and return up to `limit` results in relevance order.
    fn search<'a>(
        &'a self,
        query: &'a str,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = tuneport_core::Result<Vec<SearchResult>>> + Send + 'a>>;
}

impl VideoSearch for Youtube {
    fn search<'a>(
        &'a self,
        query: &'a str,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = tuneport_core::Result<Vec<SearchResult>>> + Send + 'a>> {
        Box::pin(async move { Youtube::search(self, query, limit).await })
    }
}

struct McpShared {
    /// Proposal + query facade only: no approve/reject methods exist here.
    queue: QueueFacade,
    config: LiveConfig,
    spotify: RwLock<Option<Arc<SpotifyClient>>>,
    youtube: RwLock<Option<Arc<dyn VideoSearch>>>,
}

/// Shared handle for the Tuneport MCP server context.
///
/// Construct with the app's [`QueueFacade`] and a [`LiveConfig`], then attach
/// the Spotify and YouTube clients once the app has connected/initialized
/// them (tools return contextual errors while a client is absent). Cloning is
/// cheap and shares the same state. [`TuneportMcp::start`] binds the loopback
/// HTTP endpoint and returns a [`BoundMcpServer`] handle.
#[derive(Clone)]
pub struct TuneportMcp {
    inner: Arc<McpShared>,
}

impl TuneportMcp {
    /// Creates a context over the given proposal/query facade and live config.
    ///
    /// Spotify and YouTube start unavailable; call [`TuneportMcp::set_spotify`]
    /// and [`TuneportMcp::set_youtube`] when they become ready.
    pub fn new(queue: QueueFacade, config: LiveConfig) -> Self {
        Self {
            inner: Arc::new(McpShared {
                queue,
                config,
                spotify: RwLock::new(None),
                youtube: RwLock::new(None),
            }),
        }
    }

    /// Attaches (or replaces) the connected Spotify client used by
    /// `list_collections` and `list_tracks`.
    pub fn set_spotify(&self, client: Arc<SpotifyClient>) {
        let mut guard = self
            .inner
            .spotify
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(client);
    }

    /// Attaches (or replaces) the initialized YouTube client used by
    /// `match_track` and `search_youtube`.
    pub fn set_youtube(&self, client: Arc<Youtube>) {
        let searcher: Arc<dyn VideoSearch> = client;
        self.set_youtube_searcher(searcher);
    }

    /// Test seam: injects a recorded-result search source for offline
    /// contract tests. Not part of the public app API.
    pub(crate) fn set_youtube_searcher(&self, searcher: Arc<dyn VideoSearch>) {
        let mut guard = self
            .inner
            .youtube
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(searcher);
    }

    /// Binds the MCP Streamable HTTP endpoint on `127.0.0.1:{port}` (loopback
    /// only) at path `/mcp` and serves it in a background Tokio task.
    ///
    /// Pass `0` to let the OS assign a free port on first run; persist the
    /// returned [`BoundMcpServer::port`] to `config.mcp_port` so later runs
    /// can reuse it. The returned handle exposes the bound address, port, and
    /// endpoint URL for discovery, and gracefully shuts the server down when
    /// dropped or via [`BoundMcpServer::shutdown`].
    pub async fn start(&self, port: u16) -> McpResult<BoundMcpServer> {
        let bind_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|source| Error::Bind { port, source })?;
        let local_addr = listener
            .local_addr()
            .map_err(|source| Error::Bind { port, source })?;
        debug_assert!(local_addr.ip().is_loopback());

        let cancellation = CancellationToken::new();
        let server_config = StreamableHttpServerConfig::default()
            .with_sse_keep_alive(None)
            .with_json_response(true)
            .with_cancellation_token(cancellation.child_token());
        let context = self.clone();
        let service: StreamableHttpService<TuneportMcpService, LocalSessionManager> =
            StreamableHttpService::new(
                move || Ok(TuneportMcpService::new(context.clone())),
                Default::default(),
                server_config,
            );
        let router = Router::new().route_service("/mcp", service);

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let server = axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        });
        let task = tokio::spawn(async move {
            if let Err(error) = server.await {
                tracing::error!(error = %error, "MCP server stopped unexpectedly");
            }
        });

        let endpoint_url = format!("http://127.0.0.1:{}/mcp", local_addr.port());
        tracing::info!(
            address = %local_addr,
            endpoint = %endpoint_url,
            "MCP server listening on loopback"
        );
        Ok(BoundMcpServer {
            local_addr,
            endpoint_url,
            cancellation,
            shutdown_tx: Some(shutdown_tx),
            task: Some(task),
        })
    }

    fn snapshot(&self) -> McpConfig {
        self.inner.config.snapshot()
    }

    fn spotify(
        &self,
        operation: &'static str,
    ) -> std::result::Result<Arc<SpotifyClient>, ToolError> {
        let guard = self
            .inner
            .spotify
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.as_ref().map(Arc::clone).ok_or_else(|| {
            ToolError::unavailable(
                operation,
                "Spotify is not connected; connect Spotify in the Tuneport app, then retry",
            )
        })
    }

    fn video_search(
        &self,
        operation: &'static str,
    ) -> std::result::Result<Arc<dyn VideoSearch>, ToolError> {
        let guard = self
            .inner
            .youtube
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.as_ref().map(Arc::clone).ok_or_else(|| {
            ToolError::unavailable(
                operation,
                "YouTube is not ready; wait for the Tuneport app to finish setting up yt-dlp and ffmpeg, then retry",
            )
        })
    }
}

/// Handle to a running loopback MCP server returned by [`TuneportMcp::start`].
pub struct BoundMcpServer {
    local_addr: SocketAddr,
    endpoint_url: String,
    cancellation: CancellationToken,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl BoundMcpServer {
    /// The actual bound loopback port (non-zero even when started with `0`).
    pub fn port(&self) -> u16 {
        self.local_addr.port()
    }

    /// The bound loopback socket address (`127.0.0.1:{port}`).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Ready-to-paste client endpoint URL: `http://127.0.0.1:{port}/mcp`.
    pub fn endpoint_url(&self) -> &str {
        &self.endpoint_url
    }

    /// Stops accepting requests and terminates active MCP sessions.
    pub async fn shutdown(mut self) {
        self.cancellation.cancel();
        if let Some(sender) = self.shutdown_tx.take() {
            let _ = sender.send(());
        }
        if let Some(mut task) = self.task.take()
            && tokio::time::timeout(Duration::from_secs(2), &mut task)
                .await
                .is_err()
        {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for BoundMcpServer {
    fn drop(&mut self) {
        self.cancellation.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl std::fmt::Debug for BoundMcpServer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BoundMcpServer")
            .field("local_addr", &self.local_addr)
            .field("endpoint_url", &self.endpoint_url)
            .finish_non_exhaustive()
    }
}

/// Per-session rmcp service; cheap to clone from the shared [`TuneportMcp`].
#[derive(Clone)]
pub(crate) struct TuneportMcpService {
    context: TuneportMcp,
    tool_router: ToolRouter<Self>,
}

impl TuneportMcpService {
    pub(crate) fn new(context: TuneportMcp) -> Self {
        Self {
            context,
            tool_router: Self::tool_router(),
        }
    }
}

#[tool_router]
impl TuneportMcpService {
    /// Read live limits and queue depth.
    #[tool(
        name = "get_limits",
        description = GET_LIMITS_DESCRIPTION,
        annotations(
            title = "Get limits",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_limits(&self) -> std::result::Result<Json<LimitsResponse>, ToolError> {
        let snapshot = self.context.snapshot();
        let jobs = self
            .context
            .inner
            .queue
            .list(JobFilter::All)
            .map_err(|error| ToolError::core("get_limits", &error, &snapshot.music_dir))?;
        let queue_depth = jobs
            .iter()
            .filter(|job| {
                matches!(
                    job.state,
                    JobState::PendingApproval | JobState::Queued | JobState::Active
                )
            })
            .count();
        Ok(Json(LimitsResponse {
            music_dir: snapshot.music_dir.display().to_string(),
            max_auto_batch: snapshot.max_auto_batch,
            hourly_download_cap: snapshot.hourly_download_cap,
            confidence_floor: snapshot.confidence_floor,
            concurrent_downloads: snapshot.concurrent_downloads,
            queue_depth,
        }))
    }

    /// List all collections across every Spotify playlist page.
    #[tool(
        name = "list_collections",
        description = LIST_COLLECTIONS_DESCRIPTION,
        annotations(
            title = "List collections",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn list_collections(&self) -> std::result::Result<Json<Vec<Collection>>, ToolError> {
        let snapshot = self.context.snapshot();
        let spotify = self.context.spotify("list_collections")?;
        let mut collections = Vec::new();
        let mut seen = HashSet::new();
        let mut offset = 0u64;
        loop {
            let page = spotify
                .collections(MAX_PLAYLISTS_LIMIT, offset)
                .await
                .map_err(|error| {
                    ToolError::core("list_collections", &error, &snapshot.music_dir)
                })?;
            let total = page.total;
            let mut playlists_in_page = 0u64;
            let mut newly_seen = 0usize;
            for collection in page.collections {
                if collection.kind == CollectionKind::Playlist {
                    playlists_in_page += 1;
                }
                if seen.insert(collection.id.clone()) {
                    collections.push(collection);
                    newly_seen += 1;
                }
            }
            // `total` counts the virtual Liked Songs collection plus all
            // playlists; stop on the last page, an empty page, a repeated-only
            // page, or when every playlist has been collected.
            let playlist_total = total.saturating_sub(1);
            let next_offset = offset.saturating_add(playlists_in_page);
            if playlists_in_page == 0 || newly_seen == 0 || next_offset >= playlist_total {
                break;
            }
            offset = next_offset;
        }
        Ok(Json(collections))
    }

    /// List one page of tracks in a collection.
    #[tool(
        name = "list_tracks",
        description = LIST_TRACKS_DESCRIPTION,
        annotations(
            title = "List tracks",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn list_tracks(
        &self,
        Parameters(request): Parameters<ListTracksRequest>,
    ) -> std::result::Result<Json<ListTracksResponse>, ToolError> {
        let snapshot = self.context.snapshot();
        if !(1..=50).contains(&request.limit) {
            return Err(ToolError::invalid_input(
                "list_tracks",
                format!("limit must be between 1 and 50, got {}", request.limit),
            ));
        }
        let spotify = self.context.spotify("list_tracks")?;
        let page: TrackPage = spotify
            .collection_tracks(&request.collection_id, request.limit, request.offset)
            .await
            .map_err(|error| ToolError::core("list_tracks", &error, &snapshot.music_dir))?;
        Ok(Json(page))
    }

    /// Search YouTube and score candidates against a track.
    #[tool(
        name = "match_track",
        description = MATCH_TRACK_DESCRIPTION,
        annotations(
            title = "Match track",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn match_track(
        &self,
        Parameters(request): Parameters<MatchTrackRequest>,
    ) -> std::result::Result<Json<Vec<MatchCandidate>>, ToolError> {
        let snapshot = self.context.snapshot();
        if !(1..=15).contains(&request.limit) {
            return Err(ToolError::invalid_input(
                "match_track",
                format!("limit must be between 1 and 15, got {}", request.limit),
            ));
        }
        if request.track.name.trim().is_empty() {
            return Err(ToolError::invalid_input(
                "match_track",
                "track.name must not be blank",
            ));
        }
        let track = Track {
            id: String::new(),
            name: request.track.name,
            artists: request.track.artists,
            album_name: None,
            album_art: None,
            duration_ms: request.track.duration_ms,
            explicit: false,
        };
        let search = self.context.video_search("match_track")?;
        let query = build_match_query(&track, &snapshot.match_query_suffix);
        let results = search
            .search(&query, request.limit as usize)
            .await
            .map_err(|error| ToolError::core("match_track", &error, &snapshot.music_dir))?;
        let candidates = score_search_results(&track, results);
        Ok(Json(candidates))
    }

    /// Raw YouTube search returning unscored candidates.
    #[tool(
        name = "search_youtube",
        description = SEARCH_YOUTUBE_DESCRIPTION,
        annotations(
            title = "Search YouTube",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn search_youtube(
        &self,
        Parameters(request): Parameters<SearchYoutubeRequest>,
    ) -> std::result::Result<Json<Vec<MatchCandidate>>, ToolError> {
        let snapshot = self.context.snapshot();
        if !(1..=15).contains(&request.limit) {
            return Err(ToolError::invalid_input(
                "search_youtube",
                format!("limit must be between 1 and 15, got {}", request.limit),
            ));
        }
        if request.query.trim().is_empty() {
            return Err(ToolError::invalid_input(
                "search_youtube",
                "query must not be blank",
            ));
        }
        let search = self.context.video_search("search_youtube")?;
        let results = search
            .search(&request.query, request.limit as usize)
            .await
            .map_err(|error| ToolError::core("search_youtube", &error, &snapshot.music_dir))?;
        let candidates: Vec<MatchCandidate> =
            results.into_iter().map(MatchCandidate::from).collect();
        Ok(Json(candidates))
    }

    /// The only write tool: propose download items as an agent batch.
    #[tool(
        name = "queue_downloads",
        description = QUEUE_DOWNLOADS_DESCRIPTION,
        annotations(
            title = "Queue downloads",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn queue_downloads(
        &self,
        Parameters(request): Parameters<QueueDownloadsRequest>,
    ) -> std::result::Result<Json<ProposalOutcomesResponse>, ToolError> {
        let snapshot = self.context.snapshot();
        for (index, item) in request.items.iter().enumerate() {
            if let Some(confidence) = item.confidence
                && confidence > 100
            {
                return Err(ToolError::invalid_input(
                    "queue_downloads",
                    format!(
                        "items[{index}].confidence must be between 0 and 100, got {confidence}"
                    ),
                ));
            }
        }
        let outcomes = self
            .context
            .inner
            .queue
            .propose(request.items, Initiator::Agent, request.note)
            .map_err(|error| ToolError::core("queue_downloads", &error, &snapshot.music_dir))?;
        Ok(Json(ProposalOutcomesResponse { outcomes }))
    }

    /// Read job status by ids or for all jobs.
    #[tool(
        name = "job_status",
        description = JOB_STATUS_DESCRIPTION,
        annotations(
            title = "Job status",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn job_status(
        &self,
        Parameters(request): Parameters<JobStatusRequest>,
    ) -> std::result::Result<Json<JobStatusResponse>, ToolError> {
        let snapshot = self.context.snapshot();
        let jobs = match (request.job_ids, request.all) {
            (Some(_), Some(_)) => {
                return Err(ToolError::invalid_input(
                    "job_status",
                    "provide exactly one of job_ids or all: true; both were supplied",
                ));
            }
            (None, None) => {
                return Err(ToolError::invalid_input(
                    "job_status",
                    "provide exactly one of job_ids or all: true; neither was supplied",
                ));
            }
            (None, Some(false)) => {
                return Err(ToolError::invalid_input(
                    "job_status",
                    "all must be true when used; pass job_ids for specific jobs",
                ));
            }
            (None, Some(true)) => self
                .context
                .inner
                .queue
                .list(JobFilter::All)
                .map_err(|error| ToolError::core("job_status", &error, &snapshot.music_dir))?,
            (Some(job_ids), None) => {
                let mut jobs = Vec::with_capacity(job_ids.len());
                let mut missing = Vec::new();
                for job_id in job_ids {
                    let mut found = self
                        .context
                        .inner
                        .queue
                        .list(JobFilter::Id(job_id.clone()))
                        .map_err(|error| {
                            ToolError::core("job_status", &error, &snapshot.music_dir)
                        })?;
                    match found.pop() {
                        Some(job) => jobs.push(job),
                        None => missing.push(job_id),
                    }
                }
                if !missing.is_empty() {
                    return Err(ToolError::invalid_input(
                        "job_status",
                        format!("unknown job id(s): {}", missing.join(", ")),
                    ));
                }
                jobs
            }
        };
        let music_dir = snapshot.music_dir;
        let jobs = jobs
            .into_iter()
            .map(|job| sanitize_job(job, &music_dir))
            .collect();
        Ok(Json(jobs))
    }
}

/// Replaces a completed job's `output_path` with its relative filename when
/// the stored path falls outside the current configured `music_dir` (for
/// example after the user changes the music folder). Paths under `music_dir`
/// are returned unchanged.
fn sanitize_job(mut job: DownloadJob, music_dir: &Path) -> DownloadJob {
    if let JobState::Completed { output_path } = &mut job.state {
        let within_music_dir = !music_dir.as_os_str().is_empty()
            && Path::new(output_path.as_str()).starts_with(music_dir);
        if !within_music_dir {
            *output_path = job.filename.clone();
        }
    }
    job
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for TuneportMcpService {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("tuneport", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Tuneport exposes Spotify library browsing, YouTube track matching, and a guarded download queue. \
                 queue_downloads is the only write tool; approvals are human-only in the Tuneport app and agents \
                 cannot approve or reject jobs. Call get_limits before queueing.",
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_job_replaces_output_path_outside_current_music_dir() {
        let filename = "Artist - Song.mp3".to_owned();
        let job = DownloadJob {
            id: "job-1".to_owned(),
            video_id: "jNQXAC9IVRw".to_owned(),
            track_name: "Song".to_owned(),
            artist_name: "Artist".to_owned(),
            all_artists: vec!["Artist".to_owned()],
            use_artist_in_filename: true,
            filename: filename.clone(),
            requested_by: Initiator::Agent,
            note: None,
            approval_reason: None,
            state: JobState::Completed {
                output_path: r"C:\Users\private\old-music\Artist - Song.mp3".to_owned(),
            },
            progress: 0,
            created_at: "2026-12-19T00:00:00.000Z".to_owned(),
            updated_at: "2026-12-19T00:00:00.000Z".to_owned(),
        };
        let sanitized = sanitize_job(job, Path::new(r"C:\Users\private\Music\Tuneport"));
        match sanitized.state {
            JobState::Completed { output_path } => assert_eq!(output_path, filename),
            other => panic!("unexpected state: {other:?}"),
        }
    }
}
