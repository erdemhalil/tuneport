//! Executor, gate 5 rate cap, confinement re-validation, progress, and
//! lifecycle tests (`specs/05-queue.md`, M3b). The `Downloader` fake is the
//! single sanctioned test double; the real YouTube client is covered by
//! `queue_e2e.rs`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rusqlite::Connection;
use serde_json::Value;
use tempfile::TempDir;
use tokio::sync::broadcast;
use tuneport_core::{
    CONFINEMENT_FAILURE_REASON, Downloader, Error, Executor, ExecutorStatus, Initiator, JobFilter,
    JobState, JobStateKind, ProgressCallback, ProgressEvent, ProposalOutcome, ProposedItem, Queue,
    QueueConfig, Result, Store, build_mp3_filename,
};

const OLD_TIMESTAMP: &str = "2000-01-01T00:00:00.000Z";

struct Harness {
    _dir: TempDir,
    db_path: PathBuf,
    music_dir: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let db_path = dir
            .path()
            .join("config")
            .join("tuneport")
            .join("tuneport.db");
        let music_dir = dir.path().join("music");
        fs::create_dir_all(&music_dir).expect("create music dir");
        Self {
            _dir: dir,
            db_path,
            music_dir,
        }
    }

    fn queue(&self) -> Queue {
        let store = Store::open(&self.db_path).expect("open store");
        Queue::open(store, QueueConfig::with_music_dir(&self.music_dir)).expect("open queue")
    }

    fn queue_with_config(&self, mutate: impl FnOnce(&mut QueueConfig)) -> Queue {
        let mut config = QueueConfig::with_music_dir(&self.music_dir);
        mutate(&mut config);
        let store = Store::open(&self.db_path).expect("open store");
        Queue::open(store, config).expect("open queue")
    }

    fn raw_conn(&self) -> Connection {
        Connection::open(&self.db_path).expect("raw connection")
    }
}

fn item(video_id: &str, track: &str, artist: &str, confidence: Option<u8>) -> ProposedItem {
    ProposedItem {
        video_id: video_id.to_owned(),
        track_name: track.to_owned(),
        artist_name: artist.to_owned(),
        all_artists: vec![artist.to_owned()],
        use_artist_in_filename: true,
        confidence,
    }
}

fn high(video_id: &str, track: &str, artist: &str) -> ProposedItem {
    item(video_id, track, artist, Some(90))
}

fn queued_id(outcome: &ProposalOutcome) -> String {
    match outcome {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued outcome, got {other:?}"),
    }
}

fn fake_bytes(video_id: &str) -> Vec<u8> {
    format!("fake-mp3-bytes:{video_id}").into_bytes()
}

fn write_fake_output(dest: &Path, video_id: &str) -> Result<()> {
    fs::write(dest, fake_bytes(video_id)).map_err(|source| Error::Io {
        path: dest.to_path_buf(),
        source,
    })
}

#[derive(Clone, Debug, Default)]
struct FakeState {
    starts: Vec<String>,
    dests: Vec<PathBuf>,
    in_flight: usize,
    max_in_flight: usize,
}

#[derive(Clone)]
enum FakeMode {
    Basic {
        progress: Vec<f64>,
    },
    FailFor {
        failing: Vec<String>,
        message: String,
        progress: Vec<f64>,
    },
    ThreadProgress {
        fractions: Vec<f64>,
    },
    Barrier {
        barrier: Arc<tokio::sync::Barrier>,
    },
    BlockForever,
    ReturnWrongPath {
        returned: PathBuf,
    },
}

struct FakeDownloader {
    state: Arc<Mutex<FakeState>>,
    mode: FakeMode,
}

impl FakeDownloader {
    fn new(mode: FakeMode) -> (Arc<Self>, Arc<Mutex<FakeState>>) {
        let state = Arc::new(Mutex::new(FakeState::default()));
        (
            Arc::new(Self {
                state: Arc::clone(&state),
                mode,
            }),
            state,
        )
    }

    async fn execute(
        &self,
        video_id: &str,
        dest: &Path,
        progress: ProgressCallback,
    ) -> Result<PathBuf> {
        match &self.mode {
            FakeMode::Basic {
                progress: fractions,
            } => {
                for fraction in fractions {
                    progress(*fraction);
                    tokio::task::yield_now().await;
                }
                write_fake_output(dest, video_id)?;
                Ok(dest.to_path_buf())
            }
            FakeMode::FailFor {
                failing,
                message,
                progress: fractions,
            } => {
                for fraction in fractions {
                    progress(*fraction);
                }
                if failing.iter().any(|failed| failed == video_id) {
                    return Err(Error::Io {
                        path: PathBuf::from("download"),
                        source: std::io::Error::other(message.clone()),
                    });
                }
                write_fake_output(dest, video_id)?;
                Ok(dest.to_path_buf())
            }
            FakeMode::ThreadProgress { fractions } => {
                let fractions = fractions.clone();
                let handle = std::thread::spawn(move || {
                    for fraction in fractions {
                        progress(fraction);
                        std::thread::sleep(Duration::from_millis(15));
                    }
                });
                while !handle.is_finished() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                handle.join().expect("progress thread must not panic");
                write_fake_output(dest, video_id)?;
                Ok(dest.to_path_buf())
            }
            FakeMode::Barrier { barrier } => {
                barrier.wait().await;
                tokio::task::yield_now().await;
                write_fake_output(dest, video_id)?;
                Ok(dest.to_path_buf())
            }
            FakeMode::BlockForever => {
                std::future::pending::<()>().await;
                unreachable!("a pending future never resolves")
            }
            FakeMode::ReturnWrongPath { returned } => {
                write_fake_output(dest, video_id)?;
                Ok(returned.clone())
            }
        }
    }
}

#[async_trait]
impl Downloader for FakeDownloader {
    async fn download_mp3(
        &self,
        video_id: &str,
        dest: &Path,
        progress: ProgressCallback,
    ) -> Result<PathBuf> {
        {
            let mut state = self.state.lock().expect("fake state lock");
            state.starts.push(video_id.to_owned());
            state.dests.push(dest.to_path_buf());
            state.in_flight += 1;
            state.max_in_flight = state.max_in_flight.max(state.in_flight);
        }
        let result = self.execute(video_id, dest, progress).await;
        {
            let mut state = self.state.lock().expect("fake state lock");
            state.in_flight = state.in_flight.saturating_sub(1);
        }
        result
    }
}

fn make_executor(queue: Queue, fake: &Arc<FakeDownloader>) -> Executor {
    let downloader: Arc<dyn Downloader> = fake.clone();
    Executor::new(queue, downloader)
}

fn drain_events(receiver: &mut broadcast::Receiver<ProgressEvent>) -> Vec<ProgressEvent> {
    let mut events = Vec::new();
    loop {
        match receiver.try_recv() {
            Ok(event) => events.push(event),
            Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => {
                break;
            }
            Err(broadcast::error::TryRecvError::Lagged(skipped)) => {
                panic!("unexpected lagged receiver ({skipped} skipped)")
            }
        }
    }
    events
}

async fn wait_until(mut predicate: impl FnMut() -> bool, timeout: Duration, label: &str) {
    let start = Instant::now();
    loop {
        if predicate() {
            return;
        }
        assert!(
            start.elapsed() < timeout,
            "timed out after {timeout:?} waiting for {label}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[derive(Clone, Debug, PartialEq)]
struct AuditRow {
    ts: String,
    actor: String,
    action: String,
    job_id: Option<String>,
    detail: Value,
}

fn audit_rows(db_path: &Path) -> Vec<AuditRow> {
    let conn = Connection::open(db_path).expect("open audit connection");
    let mut statement = conn
        .prepare("SELECT ts, actor, action, job_id, detail FROM audit ORDER BY id ASC")
        .expect("prepare audit query");
    let rows = statement
        .query_map([], |row| {
            let detail: String = row.get(4)?;
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                detail,
            ))
        })
        .expect("query audit");
    rows.map(|row| {
        let (ts, actor, action, job_id, detail) = row.expect("audit row");
        AuditRow {
            ts,
            actor,
            action,
            job_id,
            detail: serde_json::from_str(&detail).expect("audit detail is JSON"),
        }
    })
    .collect()
}

fn actions_for(rows: &[AuditRow], job_id: &str) -> Vec<String> {
    rows.iter()
        .filter(|row| row.job_id.as_deref() == Some(job_id))
        .map(|row| row.action.clone())
        .collect()
}

fn job_by_id(queue: &Queue, job_id: &str) -> tuneport_core::DownloadJob {
    queue
        .list(JobFilter::Id(job_id.to_owned()))
        .expect("list job")
        .pop()
        .expect("job exists")
}

#[tokio::test]
async fn happy_path_auto_queued_job_completes_with_file_audit_and_progress() {
    let harness = Harness::new();
    let queue = harness.queue();
    let expected_filename =
        build_mp3_filename("Me at the zoo", "jawed", &["jawed".to_owned()], Some(true));
    assert_eq!(expected_filename, "jawed - Me at the zoo.mp3");

    let outcomes = queue
        .propose(
            vec![high("jNQXAC9IVRw", "Me at the zoo", "jawed")],
            Initiator::Human,
            Some("happy path".to_owned()),
        )
        .expect("propose");
    let job_id = queued_id(&outcomes[0]);
    let job = job_by_id(&queue, &job_id);
    assert_eq!(job.filename, expected_filename);

    let (fake, state) = FakeDownloader::new(FakeMode::Basic {
        progress: vec![0.5, 1.0],
    });
    let executor = make_executor(queue.clone(), &fake);
    let mut events = executor.subscribe();
    executor.run_until_idle().await.expect("run executor");

    let expected_path = harness.music_dir.join(&expected_filename);
    let state = state.lock().expect("state lock");
    assert_eq!(state.starts, vec!["jNQXAC9IVRw"]);
    assert_eq!(state.dests, vec![expected_path.clone()]);
    assert_eq!(state.max_in_flight, 1);
    drop(state);

    let bytes = fs::read(&expected_path).expect("read downloaded file");
    assert_eq!(bytes, fake_bytes("jNQXAC9IVRw"));
    assert_eq!(
        bytes.len() as u64,
        fs::metadata(&expected_path).unwrap().len()
    );

    let completed = job_by_id(&queue, &job_id);
    let expected_path_string = expected_path.to_string_lossy().into_owned();
    assert_eq!(
        completed.state,
        JobState::Completed {
            output_path: expected_path_string.clone()
        }
    );
    assert_eq!(completed.progress, 0);

    let events = drain_events(&mut events);
    assert_eq!(
        events,
        vec![
            ProgressEvent {
                job_id: job_id.clone(),
                progress: 50
            },
            ProgressEvent {
                job_id: job_id.clone(),
                progress: 100
            },
        ]
    );

    let rows = audit_rows(&harness.db_path);
    assert_eq!(
        actions_for(&rows, &job_id),
        vec![
            "created",
            "gate_confinement",
            "gate_dedupe",
            "gate_confidence_floor",
            "gate_batch_limit",
            "queued",
            "started",
            "completed",
        ]
    );
    let started = rows
        .iter()
        .find(|row| row.job_id.as_deref() == Some(&job_id) && row.action == "started")
        .expect("started row");
    assert_eq!(started.actor, "system");
    let completed_row = rows
        .iter()
        .find(|row| row.job_id.as_deref() == Some(&job_id) && row.action == "completed")
        .expect("completed row");
    assert_eq!(completed_row.actor, "system");
    assert_eq!(completed_row.detail["output_path"], expected_path_string);
    assert_eq!(completed_row.detail["size_bytes"], bytes.len() as u64);
}

#[tokio::test]
async fn pending_approval_job_waits_and_downloads_after_human_approval() {
    let harness = Harness::new();
    let queue = harness.queue();
    let outcomes = queue
        .propose(
            vec![item("pendingJob1", "Weak Match", "Artist", Some(10))],
            Initiator::Agent,
            None,
        )
        .expect("propose pending");
    let job_id = match &outcomes[0] {
        ProposalOutcome::PendingApproval { job_id, .. } => job_id.clone(),
        other => panic!("expected pending approval, got {other:?}"),
    };

    let (fake, state) = FakeDownloader::new(FakeMode::Basic { progress: vec![] });
    let executor = make_executor(queue.clone(), &fake);
    let mut events = executor.subscribe();
    executor.run_until_idle().await.expect("idle run");
    assert!(state.lock().expect("state").starts.is_empty());
    assert_eq!(job_by_id(&queue, &job_id).state, JobState::PendingApproval);
    assert!(
        audit_rows(&harness.db_path)
            .iter()
            .all(|row| row.action != "started")
    );
    assert!(drain_events(&mut events).is_empty());

    queue.approve(&job_id).expect("human approve");
    executor.run_until_idle().await.expect("run after approval");
    assert_eq!(state.lock().expect("state").starts, vec!["pendingJob1"]);
    let job = job_by_id(&queue, &job_id);
    let expected_path = harness.music_dir.join(&job.filename);
    assert_eq!(
        job.state,
        JobState::Completed {
            output_path: expected_path.to_string_lossy().into_owned()
        }
    );
    assert!(expected_path.is_file());
}

#[tokio::test]
async fn collision_suffix_filename_is_used_for_destination_and_completion() {
    let harness = Harness::new();
    let queue = harness.queue();
    let outcomes = queue
        .propose(
            vec![
                high("vidA0000001", "Same", "Artist"),
                high("vidB0000002", "Same", "Artist"),
            ],
            Initiator::Human,
            None,
        )
        .expect("propose");
    let ids: Vec<_> = outcomes.iter().map(queued_id).collect();
    let jobs = queue.list(JobFilter::All).expect("list");
    assert_eq!(jobs[0].filename, "Artist - Same.mp3");
    assert_eq!(jobs[1].filename, "Artist - Same (vidB0000002).mp3");

    let (fake, state) = FakeDownloader::new(FakeMode::Basic { progress: vec![] });
    let executor = make_executor(queue.clone(), &fake);
    executor.run_until_idle().await.expect("run");

    let expected_paths = vec![
        harness.music_dir.join(&jobs[0].filename),
        harness.music_dir.join(&jobs[1].filename),
    ];
    for (job, expected_path) in jobs.iter().zip(&expected_paths) {
        let job = job_by_id(&queue, &job.id);
        assert_eq!(
            job.state,
            JobState::Completed {
                output_path: expected_path.to_string_lossy().into_owned()
            }
        );
        assert_eq!(
            fs::read(expected_path).expect("read output"),
            fake_bytes(&job.video_id)
        );
    }
    let state = state.lock().expect("state");
    assert_eq!(state.dests.len(), 2);
    for expected in &expected_paths {
        assert!(state.dests.contains(expected));
    }
    drop(state);

    let rows = audit_rows(&harness.db_path);
    for (job, expected_path) in jobs.iter().zip(&expected_paths) {
        let completed = rows
            .iter()
            .find(|row| row.job_id.as_deref() == Some(&job.id) && row.action == "completed")
            .expect("completed row");
        assert_eq!(
            completed.detail["output_path"],
            expected_path.to_string_lossy().as_ref()
        );
        assert_eq!(
            completed.detail["size_bytes"],
            fake_bytes(&job.video_id).len() as u64
        );
    }
    assert_eq!(ids.len(), 2);
}

#[tokio::test]
async fn concurrency_caps_in_flight_at_configured_limit_and_preserves_fifo_start_order() {
    let harness = Harness::new();
    let queue = harness.queue_with_config(|config| {
        config.concurrent_downloads = 2;
    });
    let items: Vec<_> = (0..4)
        .map(|index| {
            high(
                &format!("concVid000{index}"),
                &format!("Track {index}"),
                "Artist",
            )
        })
        .collect();
    let outcomes = queue
        .propose(items, Initiator::Human, None)
        .expect("propose");
    let ids: Vec<_> = outcomes.iter().map(queued_id).collect();

    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let (fake, state) = FakeDownloader::new(FakeMode::Barrier { barrier });
    let executor = make_executor(queue.clone(), &fake);
    tokio::time::timeout(Duration::from_secs(5), executor.run_until_idle())
        .await
        .expect("executor timed out (concurrency slots did not overlap)")
        .expect("run");

    let state = state.lock().expect("state");
    assert_eq!(state.max_in_flight, 2, "never more than two in flight");
    assert_eq!(state.starts.len(), 4);
    // Queue claims (`started` audit rows) are FIFO; concurrently scheduled
    // tasks may enter the fake in either order within a pair.
    let mut pair_one = state.starts[..2].to_vec();
    pair_one.sort();
    assert_eq!(pair_one, vec!["concVid0000", "concVid0001"]);
    let mut pair_two = state.starts[2..].to_vec();
    pair_two.sort();
    assert_eq!(pair_two, vec!["concVid0002", "concVid0003"]);
    assert_eq!(state.in_flight, 0);
    drop(state);

    let started_job_ids: Vec<String> = audit_rows(&harness.db_path)
        .into_iter()
        .filter(|row| row.action == "started")
        .filter_map(|row| row.job_id)
        .collect();
    assert_eq!(started_job_ids, ids, "Queued -> Active claims are FIFO");
    for id in &ids {
        let job = job_by_id(&queue, id);
        assert!(matches!(job.state, JobState::Completed { .. }));
        assert!(harness.music_dir.join(&job.filename).is_file());
    }
}

#[tokio::test]
async fn rate_cap_keeps_excess_jobs_queued_and_shows_waiting_status_until_window_frees() {
    let harness = Harness::new();
    let queue = harness.queue_with_config(|config| {
        config.hourly_download_cap = 2;
    });
    let outcomes = queue
        .propose(
            vec![
                high("rateCap0001", "One", "Artist"),
                high("rateCap0002", "Two", "Artist"),
                high("rateCap0003", "Three", "Artist"),
            ],
            Initiator::Human,
            None,
        )
        .expect("propose");
    let ids: Vec<_> = outcomes.iter().map(queued_id).collect();

    let (fake, state) = FakeDownloader::new(FakeMode::Basic { progress: vec![] });
    let executor = make_executor(queue.clone(), &fake);
    executor.run_until_idle().await.expect("first run");

    let mut first_starts = state.lock().expect("state").starts.clone();
    first_starts.sort();
    assert_eq!(first_starts, vec!["rateCap0001", "rateCap0002"]);
    assert!(matches!(
        job_by_id(&queue, &ids[0]).state,
        JobState::Completed { .. }
    ));
    assert!(matches!(
        job_by_id(&queue, &ids[1]).state,
        JobState::Completed { .. }
    ));
    let waiting = job_by_id(&queue, &ids[2]);
    assert_eq!(waiting.state, JobState::Queued);
    assert_eq!(waiting.progress, 0);
    assert_eq!(queue.list(JobFilter::All).expect("list").len(), 3);

    assert_eq!(
        executor.status().expect("status"),
        ExecutorStatus {
            starts_in_window: 2,
            hourly_download_cap: 2,
            rate_limited: true,
            waiting_job_ids: vec![ids[2].clone()],
        }
    );
    let rows = audit_rows(&harness.db_path);
    assert_eq!(rows.iter().filter(|row| row.action == "started").count(), 2);
    assert_eq!(
        rows.iter().filter(|row| row.action == "completed").count(),
        2
    );
    let started_ids: Vec<String> = rows
        .iter()
        .filter(|row| row.action == "started")
        .filter_map(|row| row.job_id.clone())
        .collect();
    assert_eq!(started_ids, ids[..2], "started rows are in FIFO order");
    assert!(
        rows.iter()
            .all(|row| !(row.job_id.as_deref() == Some(&ids[2]) && row.action == "rejected"))
    );

    // Starts are counted, not completions: aging completed rows alone does
    // not free the rate window.
    let conn = harness.raw_conn();
    conn.execute(
        "UPDATE audit SET ts = ?1 WHERE action = 'completed'",
        [OLD_TIMESTAMP],
    )
    .expect("age completed rows");
    drop(conn);
    executor.run_until_idle().await.expect("still capped");
    assert_eq!(state.lock().expect("state").starts.len(), 2);
    assert_eq!(job_by_id(&queue, &ids[2]).state, JobState::Queued);
    assert!(executor.status().expect("status").rate_limited);

    // Once the started rows age out of the rolling hour, the waiting job
    // starts and completes.
    let conn = harness.raw_conn();
    conn.execute(
        "UPDATE audit SET ts = ?1 WHERE action = 'started'",
        [OLD_TIMESTAMP],
    )
    .expect("age started rows");
    drop(conn);
    executor
        .run_until_idle()
        .await
        .expect("run after window frees");
    let mut final_starts = state.lock().expect("state").starts.clone();
    final_starts.sort();
    assert_eq!(
        final_starts,
        vec!["rateCap0001", "rateCap0002", "rateCap0003"]
    );
    for id in &ids {
        assert!(matches!(
            job_by_id(&queue, id).state,
            JobState::Completed { .. }
        ));
    }
    assert_eq!(
        executor.status().expect("status"),
        ExecutorStatus {
            starts_in_window: 1,
            hourly_download_cap: 2,
            rate_limited: false,
            waiting_job_ids: Vec::new(),
        }
    );
    let rows = audit_rows(&harness.db_path);
    assert_eq!(rows.iter().filter(|row| row.action == "started").count(), 3);
    assert_eq!(
        rows.iter().filter(|row| row.action == "completed").count(),
        3
    );
    let started_ids: Vec<String> = rows
        .iter()
        .filter(|row| row.action == "started")
        .filter_map(|row| row.job_id.clone())
        .collect();
    assert_eq!(started_ids, ids, "started rows stay in FIFO order");
}

#[tokio::test]
async fn background_loop_waits_for_rate_window_then_starts_waiting_job() {
    let harness = Harness::new();
    let queue = harness.queue_with_config(|config| {
        config.hourly_download_cap = 2;
    });
    let outcomes = queue
        .propose(
            vec![
                high("bgCap000001", "One", "Artist"),
                high("bgCap000002", "Two", "Artist"),
                high("bgCap000003", "Three", "Artist"),
            ],
            Initiator::Human,
            None,
        )
        .expect("propose");
    let ids: Vec<_> = outcomes.iter().map(queued_id).collect();

    let (fake, state) = FakeDownloader::new(FakeMode::Basic { progress: vec![] });
    let executor = Arc::new(make_executor(queue.clone(), &fake));
    let handle = executor.start().expect("start executor");
    assert!(matches!(
        executor.start(),
        Err(Error::ExecutorAlreadyRunning)
    ));

    wait_until(
        || {
            let completed = queue
                .list(JobFilter::State(JobStateKind::Completed))
                .expect("list completed")
                .len();
            let queued = queue
                .list(JobFilter::State(JobStateKind::Queued))
                .expect("list queued")
                .len();
            completed == 2 && queued == 1
        },
        Duration::from_secs(5),
        "two downloads complete and third is rate-limited",
    )
    .await;
    assert_eq!(
        executor.status().expect("status").waiting_job_ids,
        vec![ids[2].clone()]
    );

    let conn = harness.raw_conn();
    conn.execute(
        "UPDATE audit SET ts = ?1 WHERE action = 'started'",
        [OLD_TIMESTAMP],
    )
    .expect("age started rows");
    drop(conn);

    wait_until(
        || {
            job_by_id(&queue, &ids[2]).state
                == JobState::Completed {
                    output_path: harness
                        .music_dir
                        .join(&job_by_id(&queue, &ids[2]).filename)
                        .to_string_lossy()
                        .into_owned(),
                }
        },
        Duration::from_secs(5),
        "rate-limited job starts after window frees",
    )
    .await;
    assert_eq!(state.lock().expect("state").starts.len(), 3);

    executor.shutdown();
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("background loop did not stop after shutdown")
        .expect("join background loop");
    assert!(!executor.status().expect("status").rate_limited);
}

#[tokio::test]
async fn confinement_revalidation_fails_escaping_rows_without_calling_downloader() {
    let harness = Harness::new();
    {
        let _store = Store::open(&harness.db_path).expect("create schema");
    }
    let outside_dir = harness.music_dir.parent().expect("parent dir");
    let absolute_outside = outside_dir.join("absolute-escape.mp3");
    let rows = [
        ("conf-escape", "confEsc0001", "../escape.mp3".to_owned()),
        (
            "conf-abs",
            "confAbs0002",
            absolute_outside.to_string_lossy().into_owned(),
        ),
    ];
    let conn = harness.raw_conn();
    for (id, video_id, filename) in &rows {
        conn.execute(
            "INSERT INTO jobs (
                id, video_id, track_name, artist_name, all_artists, use_artist_in_filename,
                filename, requested_by, state, output_path, reason, progress, created_at, updated_at
            ) VALUES (?1, ?2, 'Track', 'Artist', '[\"Artist\"]', 1, ?3, 'human', 'queued', NULL, NULL, 0, ?4, ?4)",
            rusqlite::params![id, video_id, filename, "2026-12-19T00:00:00.000Z"],
        )
        .expect("insert escaping job");
    }
    drop(conn);

    let queue = harness.queue();
    let (fake, state) = FakeDownloader::new(FakeMode::Basic { progress: vec![] });
    let executor = make_executor(queue.clone(), &fake);
    executor.run_until_idle().await.expect("run");

    assert!(
        state.lock().expect("state").starts.is_empty(),
        "downloader must never be called for an escaping destination"
    );
    for (id, _, _) in &rows {
        let job = job_by_id(&queue, id);
        assert_eq!(
            job.state,
            JobState::Failed {
                reason: CONFINEMENT_FAILURE_REASON.to_owned()
            }
        );
        assert_eq!(job.progress, 0);
    }
    assert!(!outside_dir.join("escape.mp3").exists());
    assert!(!absolute_outside.exists());
    assert!(!harness.music_dir.join("escape.mp3").exists());

    let audit = audit_rows(&harness.db_path);
    for (id, _, _) in &rows {
        let actions = actions_for(&audit, id);
        assert!(actions.contains(&"failed".to_owned()));
        assert!(!actions.contains(&"completed".to_owned()));
        let failed = audit
            .iter()
            .find(|row| row.job_id.as_deref() == Some(id) && row.action == "failed")
            .expect("failed audit row");
        assert_eq!(failed.actor, "system");
        assert_eq!(failed.detail["reason"], CONFINEMENT_FAILURE_REASON);
    }
}

#[tokio::test]
async fn failed_download_records_sanitized_reason_and_worker_continues() {
    let harness = Harness::new();
    let queue = harness.queue_with_config(|config| {
        config.concurrent_downloads = 1;
    });
    let outcomes = queue
        .propose(
            vec![
                high("failVid0001", "Broken", "Artist"),
                high("okVid00001", "Working", "Artist"),
            ],
            Initiator::Human,
            None,
        )
        .expect("propose");
    let failing_id = queued_id(&outcomes[0]);
    let ok_id = queued_id(&outcomes[1]);

    let secret_url = "https://media.example/video?sig=topsecret";
    let (fake, state) = FakeDownloader::new(FakeMode::FailFor {
        failing: vec!["failVid0001".to_owned()],
        message: format!("upstream {secret_url} failed"),
        progress: vec![],
    });
    let executor = make_executor(queue.clone(), &fake);
    let mut events = executor.subscribe();
    executor.run_until_idle().await.expect("run");

    assert_eq!(
        state.lock().expect("state").starts,
        vec!["failVid0001", "okVid00001"]
    );
    let failed = job_by_id(&queue, &failing_id);
    let reason = match &failed.state {
        JobState::Failed { reason } => reason.clone(),
        other => panic!("expected failed state, got {other:?}"),
    };
    assert!(reason.contains("I/O error at download"), "{reason}");
    assert!(reason.contains("[redacted-url]"), "{reason}");
    assert!(reason.contains("failed"), "{reason}");
    assert!(!reason.contains("topsecret"), "{reason}");
    assert!(!reason.contains("media.example"), "{reason}");
    assert!(!reason.contains("https://"), "{reason}");
    assert_eq!(failed.progress, 0);

    let ok = job_by_id(&queue, &ok_id);
    let ok_path = harness.music_dir.join(&ok.filename);
    assert_eq!(
        ok.state,
        JobState::Completed {
            output_path: ok_path.to_string_lossy().into_owned()
        }
    );
    assert_eq!(
        fs::read(&ok_path).expect("read ok output"),
        fake_bytes("okVid00001")
    );

    let audit = audit_rows(&harness.db_path);
    let failed_row = audit
        .iter()
        .find(|row| row.job_id.as_deref() == Some(&failing_id) && row.action == "failed")
        .expect("failed audit row");
    assert_eq!(failed_row.actor, "system");
    assert_eq!(failed_row.detail["reason"], reason);
    let completed_row = audit
        .iter()
        .find(|row| row.job_id.as_deref() == Some(&ok_id) && row.action == "completed")
        .expect("completed audit row");
    assert_eq!(completed_row.actor, "system");

    let events = drain_events(&mut events);
    assert_eq!(
        events,
        vec![ProgressEvent {
            job_id: ok_id,
            progress: 100
        }]
    );
}

#[tokio::test]
async fn progress_throttles_whole_percent_deduplicates_and_broadcasts_from_worker_thread() {
    let harness = Harness::new();
    let queue = harness.queue();
    let id = queued_id(
        &queue
            .propose(
                vec![high("progress001", "Progress", "Artist")],
                Initiator::Human,
                None,
            )
            .expect("propose")[0],
    );
    let (fake, _state) = FakeDownloader::new(FakeMode::ThreadProgress {
        fractions: vec![0.0, 0.10, 0.104, 0.50, 0.50, 0.999, 1.0],
    });
    let executor = make_executor(queue.clone(), &fake);
    let mut receiver = executor.subscribe();
    let runner = {
        let executor = executor.clone();
        tokio::spawn(async move { executor.run_until_idle().await })
    };

    let mut events = Vec::new();
    let mut db_progress = Vec::new();
    loop {
        while let Ok(event) = receiver.try_recv() {
            events.push(event);
        }
        if let Some(job) = queue.list(JobFilter::Id(id.clone())).expect("list").pop()
            && matches!(job.state, JobState::Active)
            && db_progress.last().copied() != Some(job.progress)
        {
            db_progress.push(job.progress);
        }
        if runner.is_finished() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    runner
        .await
        .expect("join executor task")
        .expect("run_until_idle");
    while let Ok(event) = receiver.try_recv() {
        events.push(event);
    }

    assert_eq!(
        events
            .iter()
            .map(|event| event.progress)
            .collect::<Vec<_>>(),
        vec![10, 50, 99, 100],
        "whole percent only, monotonic, duplicates/initial zero suppressed"
    );
    assert!(events.iter().all(|event| event.job_id == id));

    assert!(!db_progress.is_empty(), "expected to observe DB progress");
    let mut previous = 0u8;
    for value in &db_progress {
        assert!(*value <= 100, "progress out of range: {db_progress:?}");
        assert!(
            *value >= previous,
            "persisted progress regressed: {db_progress:?}"
        );
        previous = *value;
    }
    assert_eq!(
        db_progress.last().copied(),
        Some(100),
        "DB should persist 100 before completion: {db_progress:?}"
    );

    let job = job_by_id(&queue, &id);
    assert!(matches!(job.state, JobState::Completed { .. }));
    assert_eq!(
        job.progress, 0,
        "M3a invariant: progress is reset when the job leaves Active"
    );
    assert_eq!(events.len(), 4, "no duplicate whole-percent writes/events");
}

#[tokio::test]
async fn progress_without_callbacks_has_no_fabricated_intermediate_ticks() {
    let harness = Harness::new();
    let queue = harness.queue();
    let id = queued_id(
        &queue
            .propose(
                vec![high("nocallback1", "Quiet", "Artist")],
                Initiator::Human,
                None,
            )
            .expect("propose")[0],
    );
    let (fake, _state) = FakeDownloader::new(FakeMode::Basic { progress: vec![] });
    let executor = make_executor(queue.clone(), &fake);
    let mut receiver = executor.subscribe();
    executor.run_until_idle().await.expect("run");

    let events = drain_events(&mut receiver);
    assert!(
        events
            .iter()
            .all(|event| event.progress == 100 && event.job_id == id),
        "only a terminal completion event may be emitted without progress callbacks: {events:?}"
    );
    assert!(events.len() <= 1);
    let job = job_by_id(&queue, &id);
    assert!(matches!(job.state, JobState::Completed { .. }));
    assert_eq!(job.progress, 0);
}

#[tokio::test]
async fn executor_construction_does_not_auto_start_queued_jobs() {
    let harness = Harness::new();
    let queue = harness.queue();
    let id = queued_id(
        &queue
            .propose(
                vec![high("noAuto0001", "Waiting", "Artist")],
                Initiator::Human,
                None,
            )
            .expect("propose")[0],
    );
    let (fake, state) = FakeDownloader::new(FakeMode::Basic { progress: vec![] });
    let executor = make_executor(queue.clone(), &fake);
    let _events = executor.subscribe();
    assert_eq!(
        executor.status().expect("status"),
        ExecutorStatus {
            starts_in_window: 0,
            hourly_download_cap: tuneport_core::DEFAULT_HOURLY_DOWNLOAD_CAP,
            rate_limited: false,
            waiting_job_ids: Vec::new(),
        }
    );

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(state.lock().expect("state").starts.is_empty());
    assert_eq!(job_by_id(&queue, &id).state, JobState::Queued);
    assert!(
        audit_rows(&harness.db_path)
            .iter()
            .all(|row| row.action != "started")
    );

    executor.run_until_idle().await.expect("explicit run");
    assert_eq!(state.lock().expect("state").starts, vec!["noAuto0001"]);
    assert!(matches!(
        job_by_id(&queue, &id).state,
        JobState::Completed { .. }
    ));
}

#[tokio::test]
async fn recovered_queued_jobs_wait_for_explicit_driver_start() {
    let harness = Harness::new();
    {
        let queue = harness.queue();
        let id = queued_id(
            &queue
                .propose(
                    vec![high("recovered01", "Recovered", "Artist")],
                    Initiator::Human,
                    None,
                )
                .expect("propose")[0],
        );
        queue
            .mark_active(&id)
            .expect("simulate interrupted active job");
    }

    let queue = harness.queue();
    let recovered_jobs = queue
        .list(JobFilter::State(JobStateKind::Queued))
        .expect("list queued");
    assert_eq!(recovered_jobs.len(), 1);
    let id = recovered_jobs[0].id.clone();
    let started_before = audit_rows(&harness.db_path)
        .iter()
        .filter(|row| row.action == "started")
        .count();
    assert_eq!(started_before, 1);

    let (fake, state) = FakeDownloader::new(FakeMode::Basic { progress: vec![] });
    let executor = make_executor(queue.clone(), &fake);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        state.lock().expect("state").starts.is_empty(),
        "recovered Queued job must wait for explicit start"
    );
    assert_eq!(job_by_id(&queue, &id).state, JobState::Queued);
    assert_eq!(
        audit_rows(&harness.db_path)
            .iter()
            .filter(|row| row.action == "started")
            .count(),
        started_before
    );

    executor.run_until_idle().await.expect("explicit run");
    assert_eq!(state.lock().expect("state").starts, vec!["recovered01"]);
    assert!(matches!(
        job_by_id(&queue, &id).state,
        JobState::Completed { .. }
    ));
    assert_eq!(
        audit_rows(&harness.db_path)
            .iter()
            .filter(|row| row.action == "started")
            .count(),
        started_before + 1
    );
}

#[tokio::test]
async fn shutdown_stops_background_loop_promptly_and_leaves_active_for_recovery() {
    let harness = Harness::new();
    let queue = harness.queue();
    let id = queued_id(
        &queue
            .propose(
                vec![high("shutdown001", "Blocked", "Artist")],
                Initiator::Human,
                None,
            )
            .expect("propose")[0],
    );
    let (fake, state) = FakeDownloader::new(FakeMode::BlockForever);
    let executor = Arc::new(make_executor(queue.clone(), &fake));
    let handle = executor.start().expect("start background executor");

    wait_until(
        || {
            state.lock().expect("state").starts.len() == 1
                && matches!(job_by_id(&queue, &id).state, JobState::Active)
        },
        Duration::from_secs(2),
        "blocked download to start",
    )
    .await;

    executor.shutdown();
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("background loop did not stop promptly")
        .expect("join background loop");
    assert_eq!(job_by_id(&queue, &id).state, JobState::Active);

    drop(executor);
    drop(queue);
    let recovered_queue = harness.queue();
    let recovered = job_by_id(&recovered_queue, &id);
    assert_eq!(recovered.state, JobState::Queued);
    assert_eq!(recovered.progress, 0);
    assert!(
        audit_rows(&harness.db_path)
            .iter()
            .any(|row| row.job_id.as_deref() == Some(&id) && row.action == "recovered")
    );
}

#[tokio::test]
async fn downloader_returning_a_path_outside_the_destination_fails_the_job() {
    let harness = Harness::new();
    let queue = harness.queue();
    let id = queued_id(
        &queue
            .propose(
                vec![high("wrongPath01", "Wrong Path", "Artist")],
                Initiator::Human,
                None,
            )
            .expect("propose")[0],
    );
    let outside = harness
        .music_dir
        .parent()
        .expect("parent dir")
        .join("outside-returned.mp3");
    fs::write(&outside, b"outside").expect("write outside file");
    let (fake, state) = FakeDownloader::new(FakeMode::ReturnWrongPath {
        returned: outside.clone(),
    });
    let executor = make_executor(queue.clone(), &fake);
    executor.run_until_idle().await.expect("run");

    assert_eq!(state.lock().expect("state").starts, vec!["wrongPath01"]);
    let job = job_by_id(&queue, &id);
    match &job.state {
        JobState::Failed { reason } => {
            assert!(
                reason.contains("outside the confined destination"),
                "{reason}"
            );
        }
        other => panic!("expected failed state, got {other:?}"),
    }
    let audit = audit_rows(&harness.db_path);
    assert!(actions_for(&audit, &id).contains(&"failed".to_owned()));
    assert!(!actions_for(&audit, &id).contains(&"completed".to_owned()));
}

#[test]
fn start_without_tokio_runtime_returns_error_instead_of_panicking() {
    let harness = Harness::new();
    let queue = harness.queue();
    let (fake, state) = FakeDownloader::new(FakeMode::Basic { progress: vec![] });
    let executor = Arc::new(make_executor(queue, &fake));
    assert!(matches!(executor.start(), Err(Error::ExecutorNoRuntime)));
    assert!(state.lock().expect("state").starts.is_empty());
}

#[tokio::test]
async fn reconfigure_music_dir_uses_current_config_for_each_dispatched_job() {
    let harness = Harness::new();
    let queue = harness.queue();
    let first_id = queued_id(
        &queue
            .propose(
                vec![high("moveVid0001", "First", "Artist")],
                Initiator::Human,
                None,
            )
            .expect("propose first")[0],
    );
    let (first_fake, first_state) = FakeDownloader::new(FakeMode::Basic { progress: vec![] });
    let executor = make_executor(queue.clone(), &first_fake);
    executor.run_until_idle().await.expect("run first");
    let first = job_by_id(&queue, &first_id);
    let first_expected = harness.music_dir.join(&first.filename);
    assert_eq!(
        first.state,
        JobState::Completed {
            output_path: first_expected.to_string_lossy().into_owned()
        }
    );
    assert_eq!(
        first_state.lock().expect("state").dests,
        vec![first_expected.clone()]
    );
    assert!(first_expected.is_file());

    let new_music_dir = harness
        .music_dir
        .parent()
        .expect("temp root")
        .join("relocated-music");
    queue
        .reconfigure(QueueConfig {
            music_dir: new_music_dir.clone(),
            ..queue.config()
        })
        .expect("reconfigure music dir");
    let second_id = queued_id(
        &queue
            .propose(
                vec![high("moveVid0002", "Second", "Artist")],
                Initiator::Human,
                None,
            )
            .expect("propose second")[0],
    );
    let (second_fake, second_state) = FakeDownloader::new(FakeMode::Basic { progress: vec![] });
    let executor = make_executor(queue.clone(), &second_fake);
    executor.run_until_idle().await.expect("run second");

    let second = job_by_id(&queue, &second_id);
    let second_expected = new_music_dir.join(&second.filename);
    assert_eq!(
        second.state,
        JobState::Completed {
            output_path: second_expected.to_string_lossy().into_owned()
        }
    );
    let second_dests = second_state.lock().expect("state").dests.clone();
    assert_eq!(second_dests, vec![second_expected.clone()]);
    assert!(second_expected.is_file());
    assert!(
        !harness.music_dir.join(&second.filename).exists(),
        "job dispatched after reconfigure must not land in the old music dir"
    );
    // The already-completed job is untouched by the config change.
    assert_eq!(job_by_id(&queue, &first_id).state, first.state);
    assert!(first_expected.is_file());
}

#[tokio::test]
async fn reconfigure_rate_cap_applies_without_restart() {
    let harness = Harness::new();
    let queue = harness.queue_with_config(|config| {
        config.hourly_download_cap = 1;
    });
    let ids: Vec<_> = queue
        .propose(
            vec![
                high("rateConf001", "One", "Artist"),
                high("rateConf002", "Two", "Artist"),
            ],
            Initiator::Human,
            None,
        )
        .expect("propose")
        .iter()
        .map(queued_id)
        .collect();
    let (fake, state) = FakeDownloader::new(FakeMode::Basic { progress: vec![] });
    let executor = make_executor(queue.clone(), &fake);
    executor.run_until_idle().await.expect("first run");
    assert_eq!(state.lock().expect("state").starts.len(), 1);
    assert!(matches!(
        job_by_id(&queue, &ids[0]).state,
        JobState::Completed { .. }
    ));
    assert_eq!(job_by_id(&queue, &ids[1]).state, JobState::Queued);
    let status = executor.status().expect("status");
    assert_eq!(status.hourly_download_cap, 1);
    assert!(status.rate_limited);
    assert_eq!(status.waiting_job_ids, vec![ids[1].clone()]);

    // Raising the cap immediately unblocks the waiting job without restart.
    queue
        .reconfigure(QueueConfig {
            hourly_download_cap: 2,
            ..queue.config()
        })
        .expect("raise cap");
    let status = executor.status().expect("status after raise");
    assert_eq!(status.hourly_download_cap, 2);
    assert!(!status.rate_limited);
    assert!(status.waiting_job_ids.is_empty());
    executor.run_until_idle().await.expect("second run");
    assert_eq!(state.lock().expect("state").starts.len(), 2);
    assert!(matches!(
        job_by_id(&queue, &ids[1]).state,
        JobState::Completed { .. }
    ));

    // Lowering the cap below the rolling-hour starts immediately holds new
    // work in Queued with visible rate-limited status.
    let third_id = queued_id(
        &queue
            .propose(
                vec![high("rateConf003", "Three", "Artist")],
                Initiator::Human,
                None,
            )
            .expect("propose third")[0],
    );
    queue
        .reconfigure(QueueConfig {
            hourly_download_cap: 1,
            ..queue.config()
        })
        .expect("lower cap");
    executor.run_until_idle().await.expect("capped run");
    assert_eq!(state.lock().expect("state").starts.len(), 2);
    assert_eq!(job_by_id(&queue, &third_id).state, JobState::Queued);
    let status = executor.status().expect("status after lower");
    assert_eq!(status.hourly_download_cap, 1);
    assert_eq!(status.starts_in_window, 2);
    assert!(status.rate_limited);
    assert_eq!(status.waiting_job_ids, vec![third_id]);
}

#[tokio::test]
async fn reconfigure_concurrency_increase_wakes_executor_for_more_parallelism() {
    let harness = Harness::new();
    let queue = harness.queue_with_config(|config| {
        config.concurrent_downloads = 1;
    });
    let ids: Vec<_> = queue
        .propose(
            vec![
                high("concLive001", "One", "Artist"),
                high("concLive002", "Two", "Artist"),
            ],
            Initiator::Human,
            None,
        )
        .expect("propose")
        .iter()
        .map(queued_id)
        .collect();
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let (fake, state) = FakeDownloader::new(FakeMode::Barrier { barrier });
    let executor = Arc::new(make_executor(queue.clone(), &fake));
    let handle = executor.start().expect("start background executor");

    wait_until(
        || state.lock().expect("state").starts.len() == 1,
        Duration::from_secs(2),
        "first job blocked at the barrier",
    )
    .await;
    assert!(matches!(job_by_id(&queue, &ids[0]).state, JobState::Active));
    assert_eq!(job_by_id(&queue, &ids[1]).state, JobState::Queued);

    queue
        .reconfigure(QueueConfig {
            concurrent_downloads: 2,
            ..queue.config()
        })
        .expect("raise concurrency");
    wait_until(
        || {
            queue
                .list(JobFilter::State(JobStateKind::Completed))
                .expect("list completed")
                .len()
                == 2
        },
        Duration::from_secs(5),
        "both jobs complete after raising concurrency",
    )
    .await;

    {
        let state = state.lock().expect("state");
        assert_eq!(state.starts.len(), 2);
        assert_eq!(state.max_in_flight, 2);
        assert_eq!(state.in_flight, 0);
    }

    executor.shutdown();
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("background loop did not stop")
        .expect("join background loop");
    for id in &ids {
        assert!(matches!(
            job_by_id(&queue, id).state,
            JobState::Completed { .. }
        ));
    }
}

#[tokio::test]
async fn reconfigure_lowering_concurrency_does_not_cancel_running_jobs() {
    let harness = Harness::new();
    let queue = harness.queue_with_config(|config| {
        config.concurrent_downloads = 2;
    });
    let ids: Vec<_> = queue
        .propose(
            vec![
                high("concDrop001", "One", "Artist"),
                high("concDrop002", "Two", "Artist"),
                high("concDrop003", "Three", "Artist"),
            ],
            Initiator::Human,
            None,
        )
        .expect("propose")
        .iter()
        .map(queued_id)
        .collect();
    let (fake, state) = FakeDownloader::new(FakeMode::BlockForever);
    let executor = Arc::new(make_executor(queue.clone(), &fake));
    let handle = executor.start().expect("start background executor");

    wait_until(
        || state.lock().expect("state").starts.len() == 2,
        Duration::from_secs(2),
        "two jobs active before lowering concurrency",
    )
    .await;
    queue
        .reconfigure(QueueConfig {
            concurrent_downloads: 1,
            ..queue.config()
        })
        .expect("lower concurrency");
    tokio::time::sleep(Duration::from_millis(80)).await;

    assert_eq!(
        state.lock().expect("state").starts.len(),
        2,
        "no new job starts while active count exceeds the lowered limit"
    );
    let active = queue
        .list(JobFilter::State(JobStateKind::Active))
        .expect("list active");
    assert_eq!(active.len(), 2, "running jobs are not cancelled");
    assert!(
        ids[..2]
            .iter()
            .all(|id| active.iter().any(|job| &job.id == id))
    );
    assert_eq!(job_by_id(&queue, &ids[2]).state, JobState::Queued);

    executor.shutdown();
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("background loop did not stop")
        .expect("join background loop");
    drop(executor);
    drop(queue);

    // Active rows survive shutdown for startup recovery as usual.
    let recovered = harness.queue();
    assert!(
        recovered
            .list(JobFilter::State(JobStateKind::Active))
            .expect("list active after recovery")
            .is_empty()
    );
    assert_eq!(
        recovered
            .list(JobFilter::State(JobStateKind::Queued))
            .expect("list queued after recovery")
            .len(),
        3
    );
}
