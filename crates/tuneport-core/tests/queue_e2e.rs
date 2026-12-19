//! Real-network end-to-end test for the queue executor (`specs/05-queue.md`):
//! propose a 1-item batch through `Queue`, start the real executor with the
//! M1 YouTube client, and verify the MP3 lands under the configured music
//! directory with the P3 filename plus full audit rows.
//!
//! Ignored by default; run before milestone sign-off with:
//!
//! ```text
//! cargo test -p tuneport-core --test queue_e2e -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Binaries auto-install into the gitignored workspace `./libs` on first use
//! (reused afterwards); the database, music dir, and client output dir live
//! in a temporary directory that is cleaned up when the test finishes.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::Value;
use tempfile::TempDir;
use tuneport_core::youtube::Youtube;
use tuneport_core::{
    Downloader, Executor, Initiator, JobFilter, JobState, ProposalOutcome, ProposedItem, Queue,
    QueueConfig, Store, build_mp3_filename,
};

const ZOO_VIDEO_ID: &str = "jNQXAC9IVRw";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crate lives in <workspace>/crates/tuneport-core")
        .to_path_buf()
}

fn libs_dir() -> PathBuf {
    workspace_root().join("libs")
}

fn synchsafe_size(bytes: &[u8]) -> Option<usize> {
    let bytes: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    Some(
        ((usize::from(bytes[0]) & 0x7f) << 21)
            | ((usize::from(bytes[1]) & 0x7f) << 14)
            | ((usize::from(bytes[2]) & 0x7f) << 7)
            | (usize::from(bytes[3]) & 0x7f),
    )
}

fn id3v2_tag_end(bytes: &[u8]) -> usize {
    if bytes.len() < 10 || &bytes[..3] != b"ID3" {
        return 0;
    }
    let Some(tag_size) = synchsafe_size(&bytes[6..10]) else {
        return 0;
    };
    let footer = if bytes[5] & 0x10 != 0 { 10 } else { 0 };
    (10 + tag_size + footer).min(bytes.len())
}

/// Returns the bitrate in kbps of the first MPEG-1 Layer III frame header
/// after any ID3v2 tag, or `None` if no such frame is found.
fn first_mpeg1_layer3_bitrate_kbps(bytes: &[u8]) -> Option<u16> {
    const MPEG1_LAYER3_KBPS: [u16; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    let data = bytes.get(id3v2_tag_end(bytes)..)?;
    for window in data.windows(4) {
        let (b0, b1, b2) = (window[0], window[1], window[2]);
        if b0 != 0xFF || (b1 & 0xE0) != 0xE0 {
            continue;
        }
        let version = (b1 >> 3) & 0x03;
        let layer = (b1 >> 1) & 0x03;
        if version != 0b11 || layer != 0b01 {
            continue;
        }
        let bitrate_index = usize::from((b2 >> 4) & 0x0F);
        let sample_rate_index = usize::from((b2 >> 2) & 0x03);
        if bitrate_index == 0 || bitrate_index == 15 || sample_rate_index == 3 {
            continue;
        }
        return Some(MPEG1_LAYER3_KBPS[bitrate_index]);
    }
    None
}

struct AuditRow {
    actor: String,
    action: String,
    detail: Value,
}

fn audit_rows(db_path: &Path, job_id: &str) -> Vec<AuditRow> {
    let conn = Connection::open(db_path).expect("open audit connection");
    let mut statement = conn
        .prepare("SELECT actor, action, detail FROM audit WHERE job_id = ?1 ORDER BY id ASC")
        .expect("prepare audit query");
    let rows = statement
        .query_map([job_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .expect("query audit rows");
    rows.map(|row| {
        let (actor, action, detail) = row.expect("audit row");
        AuditRow {
            actor,
            action,
            detail: serde_json::from_str(&detail).expect("audit detail is JSON"),
        }
    })
    .collect()
}

#[tokio::test]
#[ignore = "real network: downloads audio via yt-dlp/ffmpeg through the real YouTube client (auto-installs binaries into ./libs on first run)"]
async fn queue_executor_real_youtube_download_end_to_end() {
    let total_started = Instant::now();
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    let music_dir = root.join("music");
    let db_path = root.join("tuneport.db");
    let client_output_dir = root.join("downloads");

    let youtube = Youtube::with_auto_binaries(libs_dir(), &client_output_dir)
        .await
        .expect("initialize real YouTube client with auto-installed binaries");
    let downloader: Arc<dyn Downloader> = Arc::new(youtube);

    let store = Store::open(&db_path).expect("open SQLite store");
    let queue = Queue::open(store, QueueConfig::with_music_dir(&music_dir)).expect("open queue");

    let expected_filename =
        build_mp3_filename("Me at the zoo", "jawed", &["jawed".to_owned()], Some(true));
    assert_eq!(expected_filename, "jawed - Me at the zoo.mp3");

    let outcomes = queue
        .propose(
            vec![ProposedItem {
                video_id: ZOO_VIDEO_ID.to_owned(),
                track_name: "Me at the zoo".to_owned(),
                artist_name: "jawed".to_owned(),
                all_artists: vec!["jawed".to_owned()],
                use_artist_in_filename: true,
                confidence: Some(100),
            }],
            Initiator::Human,
            Some("real e2e".to_owned()),
        )
        .expect("propose 1-item batch");
    assert_eq!(outcomes.len(), 1);
    let job_id = match &outcomes[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued outcome, got {other:?}"),
    };
    let proposed_job = queue
        .list(JobFilter::Id(job_id.clone()))
        .expect("list proposed job")
        .pop()
        .expect("proposed job exists");
    assert_eq!(proposed_job.filename, expected_filename);

    let executor = Arc::new(Executor::new(queue.clone(), downloader));
    let mut progress_receiver = executor.subscribe();
    let drive_started = Instant::now();
    let handle = executor.start().expect("start executor");

    let expected_path = music_dir.join(&expected_filename);
    let outcome = tokio::time::timeout(Duration::from_secs(180), async {
        let mut events = Vec::new();
        let job = loop {
            while let Ok(event) = progress_receiver.try_recv() {
                events.push(event);
            }
            let job = queue
                .list(JobFilter::Id(job_id.clone()))
                .expect("list job")
                .pop()
                .expect("job exists");
            match &job.state {
                JobState::Completed { .. } => break job,
                JobState::Failed { reason } => panic!("real queue download failed: {reason}"),
                _ => {}
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        while let Ok(event) = progress_receiver.try_recv() {
            events.push(event);
        }
        (job, events)
    })
    .await;
    let (completed_job, events) = match outcome {
        Ok(result) => result,
        Err(_) => {
            executor.shutdown();
            let _ = handle.await;
            panic!("timed out waiting for real queue download to complete");
        }
    };
    let drive_elapsed = drive_started.elapsed();

    executor.shutdown();
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("executor background loop did not stop")
        .expect("join executor");

    assert_eq!(
        completed_job.state,
        JobState::Completed {
            output_path: expected_path.to_string_lossy().into_owned()
        }
    );
    assert_eq!(completed_job.filename, expected_filename);
    assert_eq!(completed_job.progress, 0);

    assert!(
        events.iter().all(|event| event.job_id == job_id),
        "progress events must belong to the proposed job"
    );
    assert!(
        events.iter().all(|event| event.progress <= 100),
        "progress events must stay in 0..=100: {events:?}"
    );
    assert!(
        events
            .windows(2)
            .all(|pair| pair[0].progress < pair[1].progress),
        "progress events must be strictly monotonic (throttled): {events:?}"
    );
    assert_eq!(
        events.last().map(|event| event.progress),
        Some(100),
        "completion must end at a real 100% event: {events:?}"
    );
    let progress_values: Vec<u8> = events.iter().map(|event| event.progress).collect();

    let bytes = fs::read(&expected_path).unwrap_or_else(|error| {
        panic!(
            "expected downloaded MP3 at {}: {error}",
            expected_path.display()
        )
    });
    assert!(
        bytes.len() > 10 * 1024,
        "expected a file larger than 10 KB, got {} bytes",
        bytes.len()
    );
    let starts_with_id3 = bytes.starts_with(b"ID3");
    let starts_with_mpeg_sync = bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xF0) == 0xE0;
    assert!(
        starts_with_id3 || starts_with_mpeg_sync,
        "expected ID3 tag or MPEG frame sync, got {:02x?}",
        &bytes[..bytes.len().min(4)]
    );
    let bitrate_kbps = first_mpeg1_layer3_bitrate_kbps(&bytes)
        .expect("expected an MPEG-1 Layer III frame header in downloaded MP3");
    assert_eq!(
        bitrate_kbps, 320,
        "expected 320 kbps MP3 (LAME max), got {bitrate_kbps} kbps"
    );

    let rows = audit_rows(&db_path, &job_id);
    for action in [
        "created",
        "gate_confinement",
        "gate_dedupe",
        "gate_confidence_floor",
        "gate_batch_limit",
        "queued",
        "started",
        "completed",
    ] {
        assert!(
            rows.iter().any(|row| row.action == action),
            "missing audit action {action:?}; got {:?}",
            rows.iter()
                .map(|row| row.action.as_str())
                .collect::<Vec<_>>()
        );
    }
    let created = rows
        .iter()
        .find(|row| row.action == "created")
        .expect("created audit row");
    assert_eq!(created.actor, "human");
    assert_eq!(created.detail["note"], "real e2e");
    assert_eq!(created.detail["confidence"], 100);
    let started = rows
        .iter()
        .find(|row| row.action == "started")
        .expect("started audit row");
    assert_eq!(started.actor, "system");
    let completed = rows
        .iter()
        .find(|row| row.action == "completed")
        .expect("completed audit row");
    assert_eq!(completed.actor, "system");
    assert_eq!(
        completed.detail["output_path"],
        expected_path.to_string_lossy().as_ref()
    );
    assert_eq!(completed.detail["size_bytes"], bytes.len() as u64);

    let action_names: Vec<&str> = rows.iter().map(|row| row.action.as_str()).collect();
    println!(
        "queue e2e: job {job_id} completed; filename={expected_filename:?}; path={}; bytes={}; id3={starts_with_id3}; bitrate_kbps={bitrate_kbps}; progress_events={progress_values:?}; audit_actions={action_names:?}; download_wait={:.2}s; total={:.2}s",
        expected_path.display(),
        bytes.len(),
        drive_elapsed.as_secs_f64(),
        total_started.elapsed().as_secs_f64(),
    );
}
