//! Headless scene registry (`specs/07-ui.md` verification).
//!
//! Every scene seeds [`AppState`] synchronously from real core state and must
//! work without a window, without a Tokio runtime, and without starting the
//! backend. Existing snapshots are reviewed like code, so scene names are
//! stable and follow a kebab-case `<screen>-<state>` convention:
//! `--scene <name> --snap <file.png>`.
//!
//! Jobs are never hardcoded fixtures: each scene opens a throwaway SQLite
//! `Store` and `Queue::open` in a temp directory and drives real
//! `propose`/`approve`/`reject`/`mark_active`/`set_progress`/`mark_completed`/
//! `mark_failed` transitions (writing real placeholder files under the temp
//! music directory before `mark_completed`). Match candidates are scored,
//! flagged, and ranked by the core matching functions over seeded search
//! results. The rate-capped status comes from a real `Executor::status` over
//! 50 real `started` audit rows and one waiting `Queued` job (the scene's
//! no-op downloader is never called). Cover art is deterministic flat-shape
//! SVG rasterized through Rune's `ImageCache`, so no network is touched.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use rune::TextEdit;
use tempfile::TempDir;
use tuneport_core::youtube::SearchResult;
use tuneport_core::{
    AutoMatchResult, BinaryStatus, Collection, CollectionKind, Config, DownloadJob, Downloader,
    Error as CoreError, Executor, Initiator, JobFilter, MatchOptions, ProgressCallback,
    ProposalOutcome, ProposedItem, Queue, QueueConfig, Store, Track, destination_for_job,
    score_search_results,
};

use crate::art::scene_cover_svg;
use crate::state::{
    AppState, LibraryState, MatchState, McpUiState, OpError, Section, SettingsDraft, SpotifyState,
    Toast, ToastTone, YoutubeUiState,
};

/// Approval note carried by the agent-proposed batch in `approval-agent`.
pub const APPROVAL_AGENT_NOTE: &str =
    "Matched all six tracks from Low Tide — the studio album. Please approve the batch.";

/// A named scene callback that seeds [`AppState`] synchronously.
pub type Scene = fn(&mut AppState);

/// `(name, apply)` pairs rendered by `--scene NAME` and listed by
/// `--list-scenes`.
pub const SCENES: &[(&str, Scene)] = &[
    ("library-empty", library_empty),
    ("library-connected", library_connected),
    ("library-error", library_error),
    ("collection-tracks", collection_tracks),
    ("match-panel", match_panel),
    ("match-error", match_error),
    ("jobs-all", jobs_all),
    ("approval-agent", approval_agent),
    ("rate-capped", rate_capped),
    ("jobs-empty", jobs_empty),
    ("settings", settings),
    ("settings-error", settings_error),
];

// -------------------------------------------------------------------------
// Procedural cover art seeding
// -------------------------------------------------------------------------

fn cover_url(scope: &str) -> String {
    format!("scene://cover/{scope}")
}

fn seed_cover(state: &mut AppState, scope: &str, seed: u32) -> String {
    let url = cover_url(scope);
    let svg = scene_cover_svg(seed);
    state.seed_art(&url, svg.as_bytes());
    url
}

fn seed_cover_for_url(state: &mut AppState, url: &str, seed: u32) {
    let svg = scene_cover_svg(seed);
    state.seed_art(url, svg.as_bytes());
}

// -------------------------------------------------------------------------
// Seeded Spotify library data (model values; browse API is network-only)
// -------------------------------------------------------------------------

struct AlbumSeed {
    title: &'static str,
    artist: &'static str,
    tracks: &'static [(&'static str, u64, bool)],
}

const ALBUMS: &[AlbumSeed] = &[
    AlbumSeed {
        title: "Low Tide",
        artist: "Mira Vale",
        tracks: &[
            ("Low Tide", 214, false),
            ("Paper Lanterns", 188, false),
            ("Salt Air", 201, false),
        ],
    },
    AlbumSeed {
        title: "Night Ferry",
        artist: "Mira Vale",
        tracks: &[("Last Ferry", 246, false), ("Slow Signal", 222, false)],
    },
    AlbumSeed {
        title: "Harbour Lights",
        artist: "Juniper Row",
        tracks: &[
            ("Harbour Lights", 203, false),
            ("Cinder Road", 176, false),
            ("Tide Tables", 231, false),
        ],
    },
    AlbumSeed {
        title: "Glasshouse",
        artist: "Sable Coast",
        tracks: &[
            ("Glasshouse", 198, false),
            ("Blue Hour", 242, false),
            ("Greenhouse", 167, false),
        ],
    },
    AlbumSeed {
        title: "Paper Moons",
        artist: "The Quiet Hours",
        tracks: &[("Paper Moons", 211, false), ("Second Sleep", 193, false)],
    },
    AlbumSeed {
        title: "Field Notes",
        artist: "Ada Mercer",
        tracks: &[
            ("Field Notes", 225, false),
            ("Mile Marker", 184, false),
            ("Dry Creek", 208, false),
        ],
    },
    AlbumSeed {
        title: "Signal Fire",
        artist: "Juniper Row",
        tracks: &[
            ("Signal Fire", 217, false),
            ("Static Bloom", 199, false),
            ("Open Water", 234, false),
        ],
    },
    AlbumSeed {
        title: "Tape Hiss",
        artist: "Sable Coast",
        tracks: &[
            ("Tape Hiss", 172, false),
            ("Cassette Sun", 205, false),
            ("Rewind", 189, true),
        ],
    },
    AlbumSeed {
        title: "Cedar & Smoke",
        artist: "Ada Mercer",
        tracks: &[("Cedar", 238, false), ("Smoke", 214, false)],
    },
    AlbumSeed {
        title: "Late Edition",
        artist: "The Quiet Hours",
        tracks: &[
            ("Late Edition", 201, false),
            ("Front Page", 186, false),
            ("Night Desk", 228, false),
        ],
    },
];

const PLAYLISTS: &[(&str, &str, &str, u64)] = &[
    ("pl01", "Late Night Drive", "Avery", 28),
    ("pl02", "Kitchen Radio", "Avery", 19),
    ("pl03", "Sunday Morning", "Avery", 32),
    ("pl04", "Deep Focus", "Spotify", 64),
    ("pl05", "Road Trip Vol. 2", "Avery", 21),
    ("pl06", "Rainy Window", "Avery", 17),
    ("pl07", "Slow Dinners", "Avery", 24),
    ("pl08", "Fresh Finds", "Spotify", 50),
    ("pl09", "Harbour Folk", "Avery", 14),
    ("pl10", "Synth & Smoke", "Avery", 22),
    ("pl11", "Acoustic Mornings", "Avery", 18),
    ("pl12", "Winter Tape", "Avery", 15),
];

fn seeded_collections(with_art: bool) -> Vec<Collection> {
    let mut collections = vec![Collection {
        id: tuneport_core::LIKED_SONGS_COLLECTION_ID.to_owned(),
        kind: CollectionKind::LikedSongs,
        name: tuneport_core::LIKED_SONGS_NAME.to_owned(),
        owner: None,
        art: with_art.then(|| cover_url("collection-liked_songs")),
        track_count: 41,
    }];
    for (id, name, owner, count) in PLAYLISTS.iter() {
        collections.push(Collection {
            id: (*id).to_owned(),
            kind: CollectionKind::Playlist,
            name: (*name).to_owned(),
            owner: Some((*owner).to_owned()),
            art: with_art.then(|| cover_url(&format!("collection-{id}"))),
            track_count: *count,
        });
    }
    collections
}

fn seed_collection_art(state: &mut AppState) {
    seed_cover(state, "collection-liked_songs", 0);
    for (index, (id, _, _, _)) in PLAYLISTS.iter().enumerate() {
        let seed = (index as u32 + 1) * 7 + 3;
        let url = cover_url(&format!("collection-{id}"));
        seed_cover_for_url(state, &url, seed);
    }
}

fn seeded_tracks(with_art: bool) -> Vec<Track> {
    let mut tracks = Vec::new();
    let mut counter = 0usize;
    for (album_index, album) in ALBUMS.iter().enumerate() {
        let art_url = cover_url(&format!("album-{album_index}"));
        for (title, duration_secs, explicit) in album.tracks {
            if tracks.len() >= 25 {
                break;
            }
            counter += 1;
            tracks.push(Track {
                id: format!("t{counter:02}"),
                name: (*title).to_owned(),
                artists: vec![album.artist.to_owned()],
                album_name: Some(album.title.to_owned()),
                album_art: with_art.then(|| art_url.clone()),
                duration_ms: *duration_secs * 1000,
                explicit: *explicit,
            });
        }
    }
    tracks
}

fn seed_album_art(state: &mut AppState) {
    for (album_index, _) in ALBUMS.iter().enumerate() {
        let url = cover_url(&format!("album-{album_index}"));
        seed_cover_for_url(state, &url, 40 + album_index as u32 * 2);
    }
}

fn seed_demo_spotify_client(state: &mut AppState) {
    state.config.spotify_client_id = "8f4c2a91d7b34e60a1c5f902b6e7d318".to_owned();
    state.settings = SettingsDraft::from_config(&state.config);
}

fn seed_library_base(state: &mut AppState, with_collection_art: bool) {
    seed_demo_spotify_client(state);
    state.spotify = SpotifyState::Connected;
    state.library = LibraryState {
        collections: seeded_collections(with_collection_art),
        collections_total: 23,
        collections_offset: 0,
        collections_limit: 12,
        collections_loading: false,
        collections_error: None,
        ..LibraryState::default()
    };
    if with_collection_art {
        seed_collection_art(state);
    }
}

// -------------------------------------------------------------------------
// Library scenes
// -------------------------------------------------------------------------

fn library_empty(state: &mut AppState) {
    *state = AppState::new();
    state.section = Section::Library;
    state.spotify = SpotifyState::NotConnected;
    state.library = LibraryState::default();
}

fn library_connected(state: &mut AppState) {
    *state = AppState::new();
    state.section = Section::Library;
    seed_library_base(state, true);
}

fn library_error(state: &mut AppState) {
    *state = AppState::new();
    state.section = Section::Library;
    seed_demo_spotify_client(state);
    state.spotify = SpotifyState::Connected;
    state.library = LibraryState {
        collections_error: Some(OpError::new(
            "Could not load collections",
            "Spotify API request failed (401 Unauthorized): reconnect Spotify and try again.",
        )),
        ..LibraryState::default()
    };
}

fn seed_tracks_view(state: &mut AppState) {
    *state = AppState::new();
    state.section = Section::Library;
    seed_library_base(state, false);
    // The open collection's 84pt header cover.
    let liked_art = cover_url("collection-liked_songs");
    if let Some(liked) = state.library.collections.first_mut() {
        liked.art = Some(liked_art.clone());
    }
    seed_cover_for_url(state, &liked_art, 0);
    seed_album_art(state);
    let tracks = seeded_tracks(true);
    let collection = state
        .library
        .collections
        .iter()
        .find(|collection| collection.id == tuneport_core::LIKED_SONGS_COLLECTION_ID)
        .cloned()
        .expect("liked songs is always seeded first");
    state.library.selected_collection = Some(collection.id);
    state.library.tracks = tracks;
    state.library.tracks_total = 41;
    state.library.tracks_offset = 0;
    state.library.tracks_limit = 25;
    state.library.tracks_loading = false;
    state.library.tracks_error = None;
    state.selected_tracks.insert("t02".to_owned());
    state.selected_tracks.insert("t05".to_owned());
    state.active_track = Some("t01".to_owned());
}

fn collection_tracks(state: &mut AppState) {
    seed_tracks_view(state);
}

fn match_panel(state: &mut AppState) {
    seed_tracks_view(state);
    let track = state
        .find_track("t01")
        .cloned()
        .expect("seeded Low Tide track");
    let result = seeded_low_tide_match(&track);
    state
        .picked_candidates
        .insert(track.id.clone(), "MvLowTide01".to_owned());
    state
        .matches
        .insert(track.id.clone(), MatchState::Loaded(result));
    state.active_track = Some(track.id);
}

fn match_error(state: &mut AppState) {
    seed_tracks_view(state);
    state.active_track = Some("t01".to_owned());
    state.matches.insert(
        "t01".to_owned(),
        MatchState::Error(OpError::new(
            "Could not match “Low Tide”",
            "YouTube search failed: the request timed out before any results arrived.",
        )),
    );
}

/// Scores seeded search results through the real core match functions.
fn seeded_low_tide_match(track: &Track) -> AutoMatchResult {
    let result_url = |id: &str| format!("https://www.youtube.com/watch?v={id}");
    let results = vec![
        SearchResult {
            video_id: "MvLowTide01".to_owned(),
            title: "Mira Vale - Low Tide (Official Audio)".to_owned(),
            channel: Some("Mira Vale - Topic".to_owned()),
            duration_secs: Some(214),
            thumbnail: None,
            url: result_url("MvLowTide01"),
        },
        SearchResult {
            video_id: "MvLowTide02".to_owned(),
            title: "Mira Vale - Low Tide (Radio Edit)".to_owned(),
            channel: Some("Mira Vale".to_owned()),
            duration_secs: Some(209),
            thumbnail: None,
            url: result_url("MvLowTide02"),
        },
        SearchResult {
            video_id: "MvLowTide03".to_owned(),
            title: "Mira Vale - Low Tide (Explicit)".to_owned(),
            channel: Some("Mira Vale".to_owned()),
            duration_secs: Some(205),
            thumbnail: None,
            url: result_url("MvLowTide03"),
        },
        SearchResult {
            video_id: "MvLowTide04".to_owned(),
            title: "Mira Vale - Low Tide (Lyrics)".to_owned(),
            channel: Some("Lyric Vault".to_owned()),
            duration_secs: Some(201),
            thumbnail: None,
            url: result_url("MvLowTide04"),
        },
        SearchResult {
            video_id: "MvLowTide05".to_owned(),
            title: "Mira Vale - Low Tide (Visualizer)".to_owned(),
            channel: Some("Mira Vale".to_owned()),
            duration_secs: None,
            thumbnail: None,
            url: result_url("MvLowTide05"),
        },
    ];
    let candidates = score_search_results(track, results);
    let options = MatchOptions::default();
    AutoMatchResult::from_ranked(candidates, options.confidence_floor)
}

// -------------------------------------------------------------------------
// Queue-backed job scenes
// -------------------------------------------------------------------------

struct SeedQueue {
    dir: TempDir,
    queue: Queue,
}

fn open_seed_queue() -> Result<SeedQueue, String> {
    let dir = tempfile::tempdir().map_err(|error| format!("create temp dir: {error}"))?;
    let db_path = dir.path().join("scene.db");
    let store = Store::open(&db_path).map_err(|error| format!("open store: {error}"))?;
    let config = QueueConfig::with_music_dir(dir.path().join("music"));
    let queue = Queue::open(store, config).map_err(|error| format!("open queue: {error}"))?;
    Ok(SeedQueue { dir, queue })
}

fn propose_one(
    queue: &Queue,
    title: &str,
    artist: &str,
    video_id: &str,
    confidence: Option<u8>,
    initiator: Initiator,
    note: Option<String>,
) -> Result<String, String> {
    let item = ProposedItem {
        video_id: video_id.to_owned(),
        track_name: title.to_owned(),
        artist_name: artist.to_owned(),
        all_artists: vec![artist.to_owned()],
        use_artist_in_filename: true,
        confidence,
    };
    let outcomes = queue
        .propose(vec![item], initiator, note)
        .map_err(|error| format!("propose {title:?}: {error}"))?;
    match outcomes.into_iter().next() {
        Some(ProposalOutcome::Queued { job_id })
        | Some(ProposalOutcome::PendingApproval { job_id, .. })
        | Some(ProposalOutcome::Completed { job_id, .. }) => Ok(job_id),
        None => Err(format!("proposal for {title:?} returned no outcome")),
    }
}

fn job_by_id(queue: &Queue, job_id: &str) -> Result<DownloadJob, String> {
    queue
        .list(JobFilter::Id(job_id.to_owned()))
        .map_err(|error| format!("load job {job_id}: {error}"))?
        .into_iter()
        .next()
        .ok_or_else(|| format!("job {job_id} not found"))
}

fn complete_job_with_placeholder(queue: &Queue, job_id: &str) -> Result<(), String> {
    let job = job_by_id(queue, job_id)?;
    let music_dir = queue.config().music_dir;
    let dest = destination_for_job(&music_dir, &job)
        .map_err(|error| format!("confine destination for {job_id}: {error}"))?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create music dir {}: {error}", parent.display()))?;
    }
    let bytes = b"scene placeholder audio bytes";
    std::fs::write(&dest, bytes)
        .map_err(|error| format!("write placeholder {}: {error}", dest.display()))?;
    queue
        .mark_completed(job_id, &dest.to_string_lossy(), bytes.len() as u64)
        .map_err(|error| format!("complete {job_id}: {error}"))
}

struct SceneDownloader;

#[async_trait]
impl Downloader for SceneDownloader {
    async fn download_mp3(
        &self,
        video_id: &str,
        dest: &Path,
        _progress: ProgressCallback,
    ) -> tuneport_core::Result<PathBuf> {
        Err(CoreError::Io {
            path: dest.to_path_buf(),
            source: std::io::Error::other(format!(
                "scene downloader must never be called (video {video_id})"
            )),
        })
    }
}

fn seed_executor(queue: &Queue) -> Executor {
    Executor::new(queue.clone(), Arc::new(SceneDownloader))
}

fn seed_error(state: &mut AppState, error: String) {
    tracing::error!(%error, "scene seed failed");
    state.toast = Some(Toast::error(&OpError::new("Could not seed scene", error)));
}

fn jobs_all(state: &mut AppState) {
    *state = AppState::new();
    state.section = Section::Jobs;
    let seed = match open_seed_queue() {
        Ok(seed) => seed,
        Err(error) => return seed_error(state, error),
    };
    let outcome = (|| -> Result<(), String> {
        let queue = &seed.queue;
        let active = propose_one(
            queue,
            "Low Tide",
            "Mira Vale",
            "MvLowTide01",
            Some(96),
            Initiator::Human,
            None,
        )?;
        queue
            .mark_active(&active)
            .map_err(|error| format!("active job: {error}"))?;
        queue
            .set_progress(&active, 62)
            .map_err(|error| format!("progress: {error}"))?;
        propose_one(
            queue,
            "Paper Lanterns",
            "Mira Vale",
            "MvLowTide02",
            Some(88),
            Initiator::Human,
            None,
        )?;
        propose_one(
            queue,
            "Slow Signal",
            "Mira Vale",
            "MvLowTide03",
            Some(42),
            Initiator::Agent,
            Some("Found a shorter upload; please check it before downloading.".to_owned()),
        )?;
        propose_one(
            queue,
            "Blue Hour",
            "Sable Coast",
            "ScBlueHour1",
            Some(52),
            Initiator::Human,
            None,
        )?;
        let completed = propose_one(
            queue,
            "Salt Air",
            "Mira Vale",
            "MvLowTide04",
            Some(91),
            Initiator::Human,
            None,
        )?;
        queue
            .mark_active(&completed)
            .map_err(|error| format!("completed job start: {error}"))?;
        complete_job_with_placeholder(queue, &completed)?;
        let failed = propose_one(
            queue,
            "Last Ferry",
            "Mira Vale",
            "MvLowTide05",
            Some(84),
            Initiator::Human,
            None,
        )?;
        queue
            .mark_active(&failed)
            .map_err(|error| format!("failed job start: {error}"))?;
        queue
            .mark_failed(&failed, "yt-dlp exited with status 1: Video unavailable")
            .map_err(|error| format!("fail job: {error}"))?;
        let rejected = propose_one(
            queue,
            "Harbour Lights",
            "Juniper Row",
            "JrHarbour01",
            Some(22),
            Initiator::Human,
            None,
        )?;
        queue
            .reject(&rejected, "Live version — not the studio track.")
            .map_err(|error| format!("reject job: {error}"))?;

        state.jobs = queue
            .list(JobFilter::All)
            .map_err(|error| format!("list jobs: {error}"))?;
        state.executor_status = seed_executor(queue).status().ok();
        Ok(())
    })();
    if let Err(error) = outcome {
        return seed_error(state, error);
    }
    state.scene_keepalive.push(seed.dir);
}

const APPROVAL_AGENT_TRACKS: [(&str, &str); 6] = [
    ("Low Tide", "MvAgent0001"),
    ("Paper Lanterns", "MvAgent0002"),
    ("Salt Air", "MvAgent0003"),
    ("Last Ferry", "MvAgent0004"),
    ("Slow Signal", "MvAgent0005"),
    ("Tide Tables", "MvAgent0006"),
];

fn approval_agent(state: &mut AppState) {
    *state = AppState::new();
    state.section = Section::Jobs;
    let seed = match open_seed_queue() {
        Ok(seed) => seed,
        Err(error) => return seed_error(state, error),
    };
    let outcome = (|| -> Result<(), String> {
        let items: Vec<ProposedItem> = APPROVAL_AGENT_TRACKS
            .iter()
            .map(|(title, video_id)| ProposedItem {
                video_id: (*video_id).to_owned(),
                track_name: (*title).to_owned(),
                artist_name: "Mira Vale".to_owned(),
                all_artists: vec!["Mira Vale".to_owned()],
                use_artist_in_filename: true,
                // Above the default floor: only the batch gate fires.
                confidence: Some(88),
            })
            .collect();
        let outcomes = seed
            .queue
            .propose(
                items,
                Initiator::Agent,
                Some(APPROVAL_AGENT_NOTE.to_owned()),
            )
            .map_err(|error| format!("agent proposal: {error}"))?;
        if outcomes.len() != APPROVAL_AGENT_TRACKS.len() {
            return Err(format!(
                "expected {} proposal outcomes, got {}",
                APPROVAL_AGENT_TRACKS.len(),
                outcomes.len()
            ));
        }
        state.jobs = seed
            .queue
            .list(JobFilter::All)
            .map_err(|error| format!("list jobs: {error}"))?;
        Ok(())
    })();
    if let Err(error) = outcome {
        return seed_error(state, error);
    }
    state.scene_keepalive.push(seed.dir);
}

fn rate_capped(state: &mut AppState) {
    *state = AppState::new();
    state.section = Section::Jobs;
    let seed = match open_seed_queue() {
        Ok(seed) => seed,
        Err(error) => return seed_error(state, error),
    };
    let outcome = (|| -> Result<(), String> {
        let queue = &seed.queue;
        for index in 0..51u32 {
            let video_id = format!("RateLim{:04}", index + 1);
            let (title, artist) = if index < 50 {
                (format!("Archive Reel {:02}", index + 1), "Harbour Tapes")
            } else {
                ("Last Ferry".to_owned(), "Mira Vale")
            };
            let job_id = propose_one(
                queue,
                &title,
                artist,
                &video_id,
                Some(90),
                Initiator::Human,
                None,
            )?;
            if index < 50 {
                queue
                    .mark_active(&job_id)
                    .map_err(|error| format!("start reel {}: {error}", index + 1))?;
                complete_job_with_placeholder(queue, &job_id)?;
            }
        }
        state.jobs = queue
            .list(JobFilter::All)
            .map_err(|error| format!("list jobs: {error}"))?;
        state.executor_status = Some(
            seed_executor(queue)
                .status()
                .map_err(|error| format!("executor status: {error}"))?,
        );
        Ok(())
    })();
    if let Err(error) = outcome {
        return seed_error(state, error);
    }
    state.scene_keepalive.push(seed.dir);
}

fn jobs_empty(state: &mut AppState) {
    *state = AppState::new();
    state.section = Section::Jobs;
}

// -------------------------------------------------------------------------
// Settings scenes
// -------------------------------------------------------------------------

fn settings_config() -> Config {
    Config {
        music_dir: PathBuf::from(r"C:\Users\Avery\Music\Tuneport"),
        confidence_floor: 65,
        max_auto_batch: 5,
        hourly_download_cap: 50,
        concurrent_downloads: 2,
        match_query_suffix: "autogenerated".to_owned(),
        spotify_client_id: "8f4c2a91d7b34e60a1c5f902b6e7d318".to_owned(),
        spotify_redirect_uri: "http://127.0.0.1:8765/callback".to_owned(),
        mcp_port: 43117,
    }
}

fn seed_settings_base(state: &mut AppState) {
    *state = AppState::new();
    state.section = Section::Settings;
    state.config = settings_config();
    state.settings = SettingsDraft::from_config(&state.config);
    state.spotify = SpotifyState::Connected;
    state.youtube = YoutubeUiState::Ready(BinaryStatus {
        binaries_dir: PathBuf::from(r"C:\Users\Avery\AppData\Roaming\tuneport\bin"),
        yt_dlp_present: true,
        ffmpeg_present: true,
    });
    state.mcp = McpUiState {
        starting: false,
        endpoint: Some("http://127.0.0.1:43117/mcp".to_owned()),
        port: Some(43117),
        error: None,
    };
}

fn settings(state: &mut AppState) {
    seed_settings_base(state);
}

fn settings_error(state: &mut AppState) {
    seed_settings_base(state);
    state.settings.confidence_floor = TextEdit::new("120");
    state.settings.invalid_field = Some("confidence_floor".to_owned());
    state.settings.field_error = Some("must be in 0..=100 (got 120)".to_owned());
    state.toast = Some(Toast {
        tone: ToastTone::Error,
        title: "Could not save settings".to_owned(),
        detail: Some("confidence_floor must be in 0..=100 (got 120)".to_owned()),
    });
}

// -------------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use tuneport_core::{ApprovalReason, AutoMatchDecision, JobState, JobStateKind};

    const REQUIRED_SCENES: &[&str] = &[
        "library-empty",
        "library-connected",
        "library-error",
        "collection-tracks",
        "match-panel",
        "match-error",
        "jobs-all",
        "approval-agent",
        "rate-capped",
        "jobs-empty",
        "settings",
        "settings-error",
    ];

    fn run_scene(name: &str) -> AppState {
        let (_, apply) = SCENES
            .iter()
            .find(|(scene_name, _)| *scene_name == name)
            .unwrap_or_else(|| panic!("scene {name} not registered"));
        let mut state = AppState::new();
        apply(&mut state);
        assert!(
            state.backend.is_none(),
            "scene {name} must not start the backend"
        );
        assert!(
            state
                .toast
                .as_ref()
                .is_none_or(|toast| toast.title != "Could not seed scene"),
            "scene {name} failed to seed: {:?}",
            state.toast
        );
        state
    }

    #[test]
    fn scenes_have_unique_names_and_include_every_required_scene() {
        let mut names = HashSet::new();
        for &(name, apply) in SCENES {
            assert!(names.insert(name), "duplicate scene name {name}");
            assert!(
                name.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
                "scene name {name} must be kebab-case"
            );
            let mut state = AppState::new();
            apply(&mut state);
            assert!(state.backend.is_none(), "scene {name} started backend");
            assert!(
                state
                    .toast
                    .as_ref()
                    .is_none_or(|toast| toast.title != "Could not seed scene"),
                "scene {name} failed to seed: {:?}",
                state.toast
            );
        }
        for required in REQUIRED_SCENES {
            assert!(names.contains(required), "missing scene {required}");
        }
    }

    #[test]
    fn library_empty_scene_is_disconnected_and_empty() {
        let state = run_scene("library-empty");
        assert_eq!(state.section, Section::Library);
        assert_eq!(state.spotify, SpotifyState::NotConnected);
        assert!(state.library.collections.is_empty());
        assert_eq!(state.pending_approvals(), 0);
    }

    #[test]
    fn library_connected_scene_has_paginated_collections_with_liked_songs_first_and_seeded_art() {
        let state = run_scene("library-connected");
        assert_eq!(state.spotify, SpotifyState::Connected);
        assert_eq!(state.library.collections.len(), 13);
        assert_eq!(
            state.library.collections[0].id,
            tuneport_core::LIKED_SONGS_COLLECTION_ID
        );
        assert_eq!(
            state.library.collections[0].kind,
            CollectionKind::LikedSongs
        );
        assert_eq!(state.library.collections_total, 23);
        assert_eq!(state.library.collections_limit, 12);
        assert_eq!(state.library.collections_offset, 0);
        for collection in &state.library.collections {
            let art = collection.art.as_ref().expect("collection art seeded");
            assert!(state.art.contains_key(art), "missing decoded art {art}");
        }
    }

    #[test]
    fn library_error_scene_keeps_operation_context() {
        let state = run_scene("library-error");
        let error = state
            .library
            .collections_error
            .as_ref()
            .expect("collections error seeded");
        assert_eq!(error.operation, "Could not load collections");
        assert!(error.message().contains("Could not load collections"));
        assert!(error.detail.contains("reconnect Spotify"));
    }

    #[test]
    fn collection_tracks_scene_is_a_real_liked_songs_page_with_active_track() {
        let state = run_scene("collection-tracks");
        assert_eq!(
            state.library.selected_collection.as_deref(),
            Some(tuneport_core::LIKED_SONGS_COLLECTION_ID)
        );
        assert_eq!(state.library.tracks.len(), 25);
        assert_eq!(state.library.tracks_total, 41);
        assert_eq!(state.library.tracks_limit, 25);
        assert_eq!(state.selected_tracks.len(), 2);
        assert!(state.selected_tracks.contains("t02"));
        assert_eq!(state.active_track.as_deref(), Some("t01"));
        assert_eq!(state.library.tracks[0].name, "Low Tide");
        assert_eq!(state.library.tracks[0].duration_ms, 214_000);
        let art = state.library.tracks[0]
            .album_art
            .as_ref()
            .expect("album art seeded");
        assert!(state.art.contains_key(art));
        assert!(matches!(
            state.matches.get("t01"),
            None | Some(MatchState::Idle)
        ));
    }

    #[test]
    fn match_panel_scene_candidates_are_ranked_and_classified_by_core() {
        let state = run_scene("match-panel");
        let Some(MatchState::Loaded(result)) = state.matches.get("t01") else {
            panic!("t01 must carry a loaded AutoMatchResult");
        };
        assert_eq!(result.decision, AutoMatchDecision::AutoAccept);
        assert_eq!(
            result.auto_accepted().map(|c| c.video_id.as_str()),
            Some("MvLowTide01")
        );
        assert_eq!(
            state.picked_candidates.get("t01").map(String::as_str),
            Some("MvLowTide01")
        );
        assert_eq!(result.candidates.len(), 5);

        let confidences: Vec<u8> = result
            .candidates
            .iter()
            .map(|candidate| {
                candidate
                    .confidence
                    .expect("match flow scores every candidate")
            })
            .collect();
        assert_eq!(confidences, vec![100, 77, 58, 39, 0]);
        assert!(
            confidences.windows(2).all(|pair| pair[0] >= pair[1]),
            "candidates must be ranked by confidence descending"
        );
        assert!(
            confidences
                .iter()
                .any(|confidence| *confidence >= state.config.confidence_floor)
        );
        assert!(
            confidences
                .iter()
                .any(|confidence| *confidence < state.config.confidence_floor)
        );
        let explicit = result
            .candidates
            .iter()
            .find(|candidate| candidate.video_id == "MvLowTide03")
            .expect("explicit candidate");
        assert!(explicit.explicit);
        let clean = result
            .candidates
            .iter()
            .find(|candidate| candidate.video_id == "MvLowTide02")
            .expect("clean radio edit candidate");
        assert!(clean.clean);
        let missing_duration = result
            .candidates
            .iter()
            .find(|candidate| candidate.video_id == "MvLowTide05")
            .expect("missing-duration candidate");
        assert_eq!(missing_duration.duration_secs, None);
        assert_eq!(missing_duration.confidence, Some(0));
    }

    #[test]
    fn match_error_scene_has_contextual_error_and_no_pick() {
        let state = run_scene("match-error");
        let Some(MatchState::Error(error)) = state.matches.get("t01") else {
            panic!("t01 must carry a match error");
        };
        assert!(error.message().contains("Could not match"));
        assert!(!state.picked_candidates.contains_key("t01"));
    }

    #[test]
    fn jobs_all_scene_covers_every_state_and_completed_file_exists() {
        let state = run_scene("jobs-all");
        assert_eq!(state.section, Section::Jobs);
        let kinds: HashSet<JobStateKind> = state
            .jobs
            .iter()
            .map(|job| JobStateKind::from(&job.state))
            .collect();
        for expected in [
            JobStateKind::PendingApproval,
            JobStateKind::Queued,
            JobStateKind::Active,
            JobStateKind::Completed,
            JobStateKind::Failed,
            JobStateKind::Rejected,
        ] {
            assert!(kinds.contains(&expected), "jobs-all missing {expected:?}");
        }
        let pending: Vec<&DownloadJob> = state
            .jobs
            .iter()
            .filter(|job| matches!(job.state, JobState::PendingApproval))
            .collect();
        assert_eq!(pending.len(), 2);
        let agent_pending = pending
            .iter()
            .find(|job| job.requested_by == Initiator::Agent)
            .expect("agent-initiated pending job");
        assert!(agent_pending.note.is_some());
        assert_eq!(
            agent_pending.approval_reason,
            Some(ApprovalReason::ConfidenceBelowFloor)
        );
        let human_pending = pending
            .iter()
            .find(|job| job.requested_by == Initiator::Human)
            .expect("human-initiated pending job");
        assert!(human_pending.note.is_none());
        assert_eq!(
            human_pending.approval_reason,
            Some(ApprovalReason::ConfidenceBelowFloor)
        );
        let active = state
            .jobs
            .iter()
            .find(|job| matches!(job.state, JobState::Active))
            .expect("active job");
        assert_eq!(active.progress, 62);
        let completed = state
            .jobs
            .iter()
            .find_map(|job| match &job.state {
                JobState::Completed { output_path } => Some(output_path),
                _ => None,
            })
            .expect("completed job");
        assert!(
            Path::new(completed).is_file(),
            "completed job placeholder file must exist at {completed}"
        );
        let rejected = state
            .jobs
            .iter()
            .find_map(|job| match &job.state {
                JobState::Rejected { reason } => Some(reason),
                _ => None,
            })
            .expect("rejected job");
        assert!(rejected.contains("Live version"));
        assert!(state.executor_status.is_some());
    }

    #[test]
    fn approval_agent_scene_is_a_real_agent_batch_over_limit_inbox() {
        let state = run_scene("approval-agent");
        assert_eq!(state.pending_approvals(), 6);
        assert_eq!(state.jobs.len(), 6);
        for job in &state.jobs {
            assert_eq!(job.requested_by, Initiator::Agent);
            assert_eq!(job.note.as_deref(), Some(APPROVAL_AGENT_NOTE));
            assert_eq!(job.approval_reason, Some(ApprovalReason::BatchOverLimit));
            assert!(matches!(job.state, JobState::PendingApproval));
        }
    }

    #[test]
    fn rate_capped_scene_uses_real_executor_status_and_waiting_job() {
        let state = run_scene("rate-capped");
        let status = state
            .executor_status
            .as_ref()
            .expect("real ExecutorStatus seeded");
        assert!(status.rate_limited);
        assert_eq!(status.starts_in_window, 50);
        assert_eq!(status.hourly_download_cap, 50);
        assert_eq!(status.waiting_job_ids.len(), 1);
        assert_eq!(state.jobs.len(), 51);
        let waiting = status.waiting_job_ids[0].clone();
        let job = state
            .jobs
            .iter()
            .find(|job| job.id == waiting)
            .expect("waiting job exists in queue");
        assert!(matches!(job.state, JobState::Queued));
        assert!(state.waiting_for_rate_window(&waiting));
        assert_eq!(
            state
                .jobs
                .iter()
                .filter(|job| matches!(job.state, JobState::Completed { .. }))
                .count(),
            50
        );
    }

    #[test]
    fn jobs_empty_scene_is_empty_with_no_badge() {
        let state = run_scene("jobs-empty");
        assert_eq!(state.section, Section::Jobs);
        assert!(state.jobs.is_empty());
        assert_eq!(state.pending_approvals(), 0);
        assert!(state.executor_status.is_none());
    }

    #[test]
    fn settings_scene_is_populated_and_settings_error_surfaces_field_and_toast() {
        let state = run_scene("settings");
        assert_eq!(state.section, Section::Settings);
        assert_eq!(state.config.confidence_floor, 65);
        assert_eq!(state.config.mcp_port, 43117);
        assert_eq!(state.settings.confidence_floor.text, "65");
        assert_eq!(
            state.mcp.endpoint.as_deref(),
            Some("http://127.0.0.1:43117/mcp")
        );
        assert!(matches!(state.youtube, YoutubeUiState::Ready(_)));
        assert_eq!(state.spotify, SpotifyState::Connected);

        let error_state = run_scene("settings-error");
        assert_eq!(
            error_state.settings.invalid_field.as_deref(),
            Some("confidence_floor")
        );
        assert!(
            error_state
                .settings
                .field_error
                .as_deref()
                .is_some_and(|detail| detail.contains("0..=100"))
        );
        let toast = error_state.toast.as_ref().expect("error toast seeded");
        assert_eq!(toast.tone, ToastTone::Error);
        assert_eq!(toast.title, "Could not save settings");
        assert!(
            toast
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("confidence_floor"))
        );
    }
}
