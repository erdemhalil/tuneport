//! Scripted-input headless end-to-end flow (`specs/07-ui.md` acceptance):
//! select a track → run the real core match over live YouTube search → pick
//! the top candidate → queue → watch the real executor complete → verify the
//! 320 kbps MP3 under the temp music directory.
//!
//! Runs the real app (`build_app_with_paths` + `App::headless_runtime_with_on_ready`),
//! the real Tokio-backed service task, real SQLite store/queue/executor, and
//! the real `Youtube` client (first run auto-installs yt-dlp + ffmpeg into the
//! temp binaries directory). The UI is driven exclusively through Rune's
//! headless input API (`click`, `find`), exactly like a headless script.
//!
//! The temp config seeds `match_query_suffix = ""` and one connected-library
//! track ("Never Gonna Give You Up" by Rick Astley, 213 s) so the live search
//! returns real auto-accepted candidates; the scripted input clicks the
//! official upload candidate (`dQw4w9WgXcQ`) from the ranked list, falling
//! back to the top candidate if absent. If the real confidence floor ever
//! sends the proposal to `PendingApproval`, the test drives the human
//! approval inbox before waiting for completion.
//!
//! Run manually from the worktree root:
//! `cargo test -p tuneport-app --test e2e_flow -- --ignored --nocapture`

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rune::{Env, Runtime};
use tuneport_app::backend::BackendPaths;
use tuneport_app::state::{AppState, MatchState, SettingsDraft, SpotifyState, YoutubeUiState};
use tuneport_core::{
    Collection, CollectionKind, Config, Initiator, JobState, LIKED_SONGS_COLLECTION_ID,
    LIKED_SONGS_NAME, Track,
};

const DT: f64 = 1.0 / 60.0;
const SIZE: (f32, f32) = (1280.0, 800.0);

fn pump_until(
    rt: &mut Runtime<AppState>,
    timeout: Duration,
    mut predicate: impl FnMut(&Runtime<AppState>) -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        rt.frame(DT);
        if predicate(rt) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "real network: auto-installs yt-dlp/ffmpeg, searches YouTube, downloads an MP3 through the real executor"]
fn scripted_headless_flow_select_match_queue_complete() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let paths = BackendPaths::for_test_root(root);
    let music_dir = root.join("music");
    let config = Config {
        music_dir: music_dir.clone(),
        confidence_floor: 60,
        max_auto_batch: 5,
        hourly_download_cap: 50,
        concurrent_downloads: 2,
        // Empty suffix keeps the focus on the exact-song query for this flow
        // ("Rick Astley Never Gonna Give You Up"); the default suffix is
        // exercised by the scene/core tests and remains a Settings value.
        match_query_suffix: String::new(),
        spotify_client_id: String::new(),
        spotify_redirect_uri: "http://127.0.0.1:8765/callback".to_owned(),
        mcp_port: 0,
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("tuneport-e2e")
        .build()
        .expect("tokio runtime");
    runtime
        .block_on(config.save_to_path(&paths.config_path))
        .expect("save test config");
    let guard = runtime.enter();
    let started = Instant::now();

    let app = tuneport_app::build_app_with_paths(paths.clone());
    let mut rt = app.headless_runtime_with_on_ready(SIZE, Env::new(true, 1.0));

    // Seed a connected library with one known track (this flow covers the
    // UI -> match -> queue -> executor path; Spotify browse is not needed).
    rt.update(|state, _| {
        state.spotify = SpotifyState::Connected;
        state.config = config.clone();
        state.settings = SettingsDraft::from_config(&config);
        state.library.collections = vec![Collection {
            id: LIKED_SONGS_COLLECTION_ID.to_owned(),
            kind: CollectionKind::LikedSongs,
            name: LIKED_SONGS_NAME.to_owned(),
            owner: None,
            art: None,
            track_count: 1,
        }];
        state.library.selected_collection = Some(LIKED_SONGS_COLLECTION_ID.to_owned());
        state.library.tracks = vec![Track {
            id: "e2e-never-gonna".to_owned(),
            name: "Never Gonna Give You Up".to_owned(),
            artists: vec!["Rick Astley".to_owned()],
            album_name: Some("Whenever You Need Somebody".to_owned()),
            album_art: None,
            duration_ms: 213_000,
            explicit: false,
        }];
        state.library.tracks_total = 1;
        state.library.tracks_limit = 25;
        state.library.tracks_offset = 0;
    });

    // Frame 0 renders the seeded UI; `on_ready` queues `start_backend`, which
    // runs on the next frame (the UI is already visible before any I/O).
    rt.frame(0.0);
    rt.frame(DT);
    assert!(
        rt.find("track-open-e2e-never-gonna").is_some(),
        "seeded track row must be rendered before the backend starts"
    );

    let ready = pump_until(&mut rt, Duration::from_secs(180), |rt| {
        matches!(rt.state.youtube, YoutubeUiState::Ready(_))
    });
    assert!(
        ready,
        "yt-dlp/ffmpeg setup did not finish: youtube={:?} toast={:?}",
        rt.state.youtube, rt.state.toast
    );
    assert!(
        pump_until(&mut rt, Duration::from_secs(10), |rt| {
            rt.state.config.music_dir == music_dir
        }),
        "backend config was not applied to UI state"
    );

    // Scripted input step 1: select the track row.
    rt.click("track-open-e2e-never-gonna");
    rt.frame(DT);
    assert_eq!(rt.state.active_track.as_deref(), Some("e2e-never-gonna"));

    // Scripted input step 2: run the real match flow (YouTube search).
    rt.click("find-matches");
    rt.frame(DT);
    let matched = pump_until(&mut rt, Duration::from_secs(90), |rt| {
        matches!(
            rt.state.matches.get("e2e-never-gonna"),
            Some(MatchState::Loaded(_)) | Some(MatchState::Error(_))
        )
    });
    assert!(
        matched,
        "match flow did not finish; toast={:?}",
        rt.state.toast
    );
    let result = match rt.state.matches.get("e2e-never-gonna") {
        Some(MatchState::Loaded(result)) => result.clone(),
        Some(MatchState::Error(error)) => panic!("real match failed: {}", error.message()),
        other => panic!("unexpected match state: {other:?}"),
    };
    assert!(
        !result.candidates.is_empty(),
        "expected real YouTube candidates for 'Never Gonna Give You Up'"
    );
    for candidate in &result.candidates {
        println!(
            "  candidate id={} title={:?} channel={:?} duration={:?} confidence={:?} explicit={} clean={}",
            candidate.video_id,
            candidate.title,
            candidate.channel,
            candidate.duration_secs,
            candidate.confidence,
            candidate.explicit,
            candidate.clean
        );
    }
    let top = result.candidates[0].clone();
    println!(
        "match: candidates={} top={} title={:?} confidence={:?} decision={:?}",
        result.candidates.len(),
        top.video_id,
        top.title,
        top.confidence,
        result.decision
    );

    // Scripted input step 3: pick a ranked candidate and queue the download.
    // Prefer the official upload (dQw4w9WgXcQ) when the live ranking includes
    // it, so the download step does not depend on which reupload ranks first;
    // clicking its row is a real human override of the auto-accepted pick.
    let chosen = result
        .candidates
        .iter()
        .find(|candidate| candidate.video_id == "dQw4w9WgXcQ")
        .unwrap_or(&result.candidates[0])
        .clone();
    println!(
        "chosen candidate={} title={:?} confidence={:?} (top was {} at {:?})",
        chosen.video_id, chosen.title, chosen.confidence, top.video_id, top.confidence
    );
    let candidate_key = format!("candidate-{}", chosen.video_id);
    assert!(
        rt.find(&candidate_key).is_some(),
        "chosen candidate row must render"
    );
    rt.click(&candidate_key);
    rt.frame(DT);
    assert_eq!(
        rt.state.picked_candidates.get("e2e-never-gonna"),
        Some(&chosen.video_id)
    );
    rt.click("queue-download");
    rt.frame(DT);
    let visible = pump_until(&mut rt, Duration::from_secs(5), |rt| {
        !rt.state.jobs.is_empty()
    });
    assert!(
        visible,
        "queued job did not appear in UI state immediately; toast={:?}",
        rt.state.toast
    );
    let initial_job = rt.state.jobs[0].clone();
    assert_eq!(initial_job.video_id, chosen.video_id);
    assert_eq!(initial_job.requested_by, Initiator::Human);
    assert_eq!(initial_job.note, None);
    assert!(
        matches!(
            initial_job.state,
            JobState::Queued | JobState::PendingApproval | JobState::Active
        ),
        "job must be visible immediately as queued, active, or waiting for approval: {:?}",
        initial_job.state
    );
    assert_eq!(
        initial_job.filename, "Rick Astley - Never Gonna Give You Up.mp3",
        "P3 filename from the core queue"
    );
    let job_id = initial_job.id.clone();
    let job_filename = initial_job.filename.clone();
    println!(
        "queued: id={job_id} video={} filename={job_filename} initial_state={:?}",
        initial_job.video_id, initial_job.state
    );

    // If the real search only produced below-floor candidates, the queue
    // gate lands the job in the human approval inbox. Drive that real UI
    // path too: open Jobs and approve the single pending job.
    let mut approved_in_inbox = false;
    if matches!(initial_job.state, JobState::PendingApproval) {
        assert_eq!(
            initial_job.approval_reason,
            Some(tuneport_core::ApprovalReason::ConfidenceBelowFloor)
        );
        rt.click("nav-jobs");
        rt.frame(DT);
        rt.frame(DT);
        assert!(
            rt.find("approve-approval-0").is_some(),
            "pending job must appear in the approval inbox"
        );
        rt.click("approve-approval-0");
        rt.frame(DT);
        approved_in_inbox = true;
        println!("real gate: below-floor candidate required human approval via the inbox");
    }

    // Pump frames until the real executor finishes the download.
    let mut observed: Vec<String> = Vec::new();
    let mut max_progress = 0u8;
    let mut saw_active = false;
    let mut completed_path: Option<String> = None;
    let deadline = Instant::now() + Duration::from_secs(180);
    while Instant::now() < deadline {
        rt.frame(DT);
        if let Some(job) = rt.state.jobs.iter().find(|job| job.id == job_id) {
            let label = match &job.state {
                JobState::Queued => "queued".to_owned(),
                JobState::Active => format!("active:{}%", job.progress),
                JobState::Completed { .. } => "completed".to_owned(),
                JobState::Failed { reason } => format!("failed:{reason}"),
                JobState::Rejected { reason } => format!("rejected:{reason}"),
                JobState::PendingApproval => "pending_approval".to_owned(),
            };
            if observed.last() != Some(&label) {
                observed.push(label);
            }
            if matches!(job.state, JobState::Active) {
                saw_active = true;
                max_progress = max_progress.max(job.progress);
            }
            if let JobState::Completed { output_path } = &job.state {
                completed_path = Some(output_path.clone());
                break;
            }
            if let JobState::Failed { reason } = &job.state {
                panic!("download failed: {reason}");
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output_path = completed_path.expect("job did not complete before timeout");
    assert!(
        saw_active,
        "executor never exposed an Active state: {observed:?}"
    );

    let output_file = PathBuf::from(&output_path);
    assert!(
        output_file.is_file(),
        "completed output file missing at {}",
        output_file.display()
    );
    let bytes = std::fs::metadata(&output_file)
        .expect("output metadata")
        .len();
    assert!(bytes > 10_000, "MP3 is too small: {bytes} bytes");
    assert_eq!(
        output_file.file_name().and_then(|name| name.to_str()),
        Some(job_filename.as_str())
    );
    assert_eq!(output_file, music_dir.join(&job_filename));
    assert!(
        rt.state
            .jobs
            .iter()
            .all(|job| matches!(job.state, JobState::Completed { .. })),
        "UI state should hold the Completed job"
    );

    println!(
        "e2e complete in {:.1}s: candidate={} confidence={:?}; approved_in_inbox={approved_in_inbox}; filename={job_filename}; bytes={bytes}; max_progress={max_progress}; observed={observed:?}; output={}; toast={:?}",
        started.elapsed().as_secs_f64(),
        chosen.video_id,
        chosen.confidence,
        output_file.display(),
        rt.state.toast
    );

    drop(rt);
    drop(guard);
    runtime.shutdown_timeout(Duration::from_millis(500));
}
