//! Queue/store/gate/audit/recovery tests for `specs/05-queue.md` (M3a).

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::Value;
use tempfile::TempDir;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tuneport_core::{
    ApprovalReason, CONFINEMENT_FAILURE_REASON, DEFAULT_CONCURRENT_DOWNLOADS,
    DEFAULT_CONFIDENCE_FLOOR, DEFAULT_HOURLY_DOWNLOAD_CAP, DEFAULT_MAX_AUTO_BATCH, DownloadJob,
    Error, Initiator, JobFilter, JobState, JobStateKind, ProposalOutcome, ProposedItem, Queue,
    QueueConfig, Store, confine_destination, destination_for_job,
};

struct Harness {
    _dir: TempDir,
    db_path: PathBuf,
    music_dir: PathBuf,
    config: QueueConfig,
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
        let config = QueueConfig::with_music_dir(&music_dir);
        Self {
            _dir: dir,
            db_path,
            music_dir,
            config,
        }
    }

    fn queue(&self) -> Queue {
        let store = Store::open(&self.db_path).expect("open store");
        Queue::open(store, self.config.clone()).expect("open queue")
    }

    fn queue_with_config(&self, config: QueueConfig) -> Queue {
        let store = Store::open(&self.db_path).expect("open store");
        Queue::open(store, config).expect("open queue")
    }

    fn raw_conn(&self) -> Connection {
        Connection::open(&self.db_path).expect("open raw connection")
    }

    fn audio_path(&self, job: &DownloadJob) -> PathBuf {
        self.music_dir.join(&job.filename)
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

fn assert_rfc3339_utc(value: &str) {
    let parsed = OffsetDateTime::parse(value, &Rfc3339)
        .unwrap_or_else(|error| panic!("expected RFC 3339 timestamp {value:?}: {error}"));
    assert_eq!(parsed.offset(), time::UtcOffset::UTC);
    assert!(value.ends_with('Z'), "expected UTC Z suffix in {value:?}");
    assert_eq!(
        value.len(),
        24,
        "expected fixed-width millisecond timestamp: {value:?}"
    );
}

fn file_size(path: &Path) -> u64 {
    fs::metadata(path).expect("file metadata").len()
}

#[test]
fn defaults_match_spec_guardrail_values() {
    assert_eq!(DEFAULT_CONFIDENCE_FLOOR, 60);
    assert_eq!(DEFAULT_MAX_AUTO_BATCH, 5);
    assert_eq!(DEFAULT_HOURLY_DOWNLOAD_CAP, 50);
    assert_eq!(DEFAULT_CONCURRENT_DOWNLOADS, 2);
    assert_eq!(CONFINEMENT_FAILURE_REASON, "confinement");

    let config = QueueConfig::default();
    assert_eq!(config.confidence_floor, 60);
    assert_eq!(config.max_auto_batch, 5);
    assert_eq!(config.hourly_download_cap, 50);
    assert_eq!(config.concurrent_downloads, 2);
    assert!(
        config
            .music_dir
            .ends_with(Path::new("Music").join("Tuneport"))
    );

    let explicit = QueueConfig::with_music_dir("custom-music");
    assert_eq!(explicit.music_dir, PathBuf::from("custom-music"));
    assert_eq!(explicit.confidence_floor, 60);
}

#[test]
fn migrations_wal_schema_version_and_reopen_are_idempotent() {
    let harness = Harness::new();
    let store = Store::open(&harness.db_path).expect("open store");
    assert_eq!(store.path(), harness.db_path.as_path());

    let conn = Connection::open(&harness.db_path).expect("second connection");
    let journal_mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("read journal mode");
    assert_eq!(journal_mode.to_lowercase(), "wal");

    let versions: Vec<(i64, String)> = conn
        .prepare("SELECT version, applied_at FROM schema_version ORDER BY version")
        .expect("prepare schema_version")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("query schema_version")
        .map(|row| row.expect("row"))
        .collect();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].0, 1);
    assert_rfc3339_utc(&versions[0].1);
    assert_eq!(versions[1].0, 2);
    assert_rfc3339_utc(&versions[1].1);

    let tables: Vec<String> = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('jobs', 'audit', 'schema_version') ORDER BY name",
        )
        .expect("prepare tables query")
        .query_map([], |row| row.get(0))
        .expect("query tables")
        .map(|row| row.expect("row"))
        .collect();
    assert_eq!(tables, vec!["audit", "jobs", "schema_version"]);

    drop(conn);
    drop(store);

    let reopened = Store::open(&harness.db_path).expect("reopen store");
    assert_eq!(reopened.path(), harness.db_path.as_path());
    let conn = Connection::open(&harness.db_path).expect("third connection");
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM schema_version", [], |row| row.get(0))
        .expect("count schema_version");
    assert_eq!(
        count, 2,
        "migrations must not make schema_version non-idempotent"
    );
}

#[test]
fn propose_five_item_batch_auto_queues_all_with_audit() {
    let harness = Harness::new();
    let queue = harness.queue();
    let items: Vec<_> = (0..5)
        .map(|index| {
            high(
                &format!("vid{index:07}"),
                &format!("Track {index}"),
                "Artist",
            )
        })
        .collect();

    let outcomes = queue
        .propose(items, Initiator::Human, Some("five-track batch".to_owned()))
        .expect("propose");
    assert_eq!(outcomes.len(), 5);
    for outcome in &outcomes {
        assert!(matches!(outcome, ProposalOutcome::Queued { .. }));
    }

    let jobs = queue.list(JobFilter::All).expect("list all");
    assert_eq!(jobs.len(), 5);
    for job in &jobs {
        assert_eq!(job.state, JobState::Queued);
        assert_eq!(job.progress, 0);
        assert_eq!(job.requested_by, Initiator::Human);
        assert_eq!(job.filename, format!("Artist - {}.mp3", job.track_name));
        assert_rfc3339_utc(&job.created_at);
        assert_rfc3339_utc(&job.updated_at);
    }
    assert_eq!(
        queue
            .list(JobFilter::Initiator(Initiator::Human))
            .expect("list human")
            .len(),
        5
    );
    assert!(
        queue
            .list(JobFilter::Initiator(Initiator::Agent))
            .expect("list agent")
            .is_empty()
    );

    let rows = audit_rows(&harness.db_path);
    let created = rows
        .iter()
        .find(|row| row.action == "created")
        .expect("created audit row");
    assert_eq!(created.actor, "human");
    assert_eq!(created.detail["note"], "five-track batch");
    assert_eq!(created.detail["confidence"], 90);
    assert_eq!(created.detail["initiator"], "human");
    assert_rfc3339_utc(&created.ts);
}

#[test]
fn batch_over_limit_six_items_all_pending_approval_atomically() {
    let harness = Harness::new();
    let queue = harness.queue();
    let items: Vec<_> = (0..6)
        .map(|index| {
            high(
                &format!("batch{index:06}"),
                &format!("Song {index}"),
                "Batch Artist",
            )
        })
        .collect();

    let outcomes = queue
        .propose(items, Initiator::Agent, Some("six items".to_owned()))
        .expect("propose");
    assert_eq!(outcomes.len(), 6);
    let mut ids = std::collections::HashSet::new();
    for outcome in &outcomes {
        match outcome {
            ProposalOutcome::PendingApproval { job_id, reason } => {
                assert_eq!(*reason, ApprovalReason::BatchOverLimit);
                assert!(ids.insert(job_id.clone()));
            }
            other => panic!("expected BatchOverLimit pending, got {other:?}"),
        }
    }

    let pending = queue
        .list(JobFilter::State(JobStateKind::PendingApproval))
        .expect("list pending");
    assert_eq!(pending.len(), 6);
    assert!(
        queue
            .list(JobFilter::State(JobStateKind::Queued))
            .expect("list queued")
            .is_empty(),
        "zero queued jobs from an over-limit batch"
    );
    assert!(
        queue
            .list(JobFilter::State(JobStateKind::Active))
            .expect("list active")
            .is_empty()
    );

    let conn = harness.raw_conn();
    let queued_rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM jobs WHERE state = 'queued'",
            [],
            |row| row.get(0),
        )
        .expect("count queued rows");
    assert_eq!(queued_rows, 0);
    let job_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
        .expect("count job rows");
    assert_eq!(job_rows, 6);

    let rows = audit_rows(&harness.db_path);
    for job in &pending {
        let actions = actions_for(&rows, &job.id);
        assert!(actions.contains(&"pending_approval".to_owned()));
        assert!(!actions.contains(&"queued".to_owned()));
        let batch_gate = rows
            .iter()
            .find(|row| row.job_id.as_deref() == Some(&job.id) && row.action == "gate_batch_limit")
            .expect("gate_batch_limit row");
        assert_eq!(batch_gate.actor, "agent");
        assert_eq!(batch_gate.detail["passed"], false);
        assert_eq!(batch_gate.detail["batch_size"], 6);
        assert_eq!(batch_gate.detail["max_auto_batch"], 5);
        let state_row = rows
            .iter()
            .find(|row| row.job_id.as_deref() == Some(&job.id) && row.action == "pending_approval")
            .expect("pending_approval row");
        assert_eq!(state_row.detail["reason"], "batch_over_limit");
    }

    // Re-proposing a pending video returns the existing pending job with its
    // original BatchOverLimit reason and creates no row.
    let existing_id = pending[0].id.clone();
    let dedupe = queue
        .propose(
            vec![high(&pending[0].video_id, "Again", "Batch Artist")],
            Initiator::Human,
            None,
        )
        .expect("re-propose pending batch job");
    assert_eq!(
        dedupe,
        vec![ProposalOutcome::PendingApproval {
            job_id: existing_id,
            reason: ApprovalReason::BatchOverLimit,
        }]
    );
    assert_eq!(queue.list(JobFilter::All).expect("list all").len(), 6);
}

#[test]
fn over_limit_batch_preserves_dedupe_hits_and_creates_no_new_queued_jobs() {
    let harness = Harness::new();
    let queue = harness.queue();
    let existing = queue
        .propose(
            vec![high("existing001", "Existing", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose existing");
    let existing_id = match &existing[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };

    let mut items = vec![high("existing001", "Existing", "Artist")];
    for index in 0..5 {
        items.push(high(
            &format!("newBatch{index:03}"),
            &format!("New {index}"),
            "Artist",
        ));
    }
    let outcomes = queue
        .propose(items, Initiator::Agent, None)
        .expect("propose");
    assert_eq!(outcomes.len(), 6);
    assert_eq!(
        outcomes[0],
        ProposalOutcome::Queued {
            job_id: existing_id.clone()
        }
    );
    for outcome in &outcomes[1..] {
        assert!(matches!(
            outcome,
            ProposalOutcome::PendingApproval {
                reason: ApprovalReason::BatchOverLimit,
                ..
            }
        ));
    }
    let queued = queue
        .list(JobFilter::State(JobStateKind::Queued))
        .expect("list queued");
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].id, existing_id);
    assert_eq!(
        queue
            .list(JobFilter::State(JobStateKind::PendingApproval))
            .expect("list pending")
            .len(),
        5
    );
}

#[test]
fn batch_over_limit_reason_takes_precedence_over_confidence_floor() {
    let harness = Harness::new();
    let queue = harness.queue();
    let mut items: Vec<_> = (0..5)
        .map(|index| {
            high(
                &format!("prec{index:07}"),
                &format!("Track {index}"),
                "Artist",
            )
        })
        .collect();
    items.push(item("lowInBatch1", "Weak", "Artist", Some(10)));

    let outcomes = queue
        .propose(items, Initiator::Human, None)
        .expect("propose");
    assert_eq!(outcomes.len(), 6);
    for outcome in &outcomes {
        assert!(matches!(
            outcome,
            ProposalOutcome::PendingApproval {
                reason: ApprovalReason::BatchOverLimit,
                ..
            }
        ));
    }

    let rows = audit_rows(&harness.db_path);
    let weak_created = rows
        .iter()
        .find(|row| {
            row.action == "created" && row.detail["video_id"].as_str() == Some("lowInBatch1")
        })
        .expect("low item created row");
    let job_id = weak_created.job_id.clone().expect("job id");
    let floor_gate = rows
        .iter()
        .find(|row| row.job_id.as_deref() == Some(&job_id) && row.action == "gate_confidence_floor")
        .expect("floor gate row");
    assert_eq!(floor_gate.detail["passed"], false);
    assert_eq!(floor_gate.detail["confidence"], 10);
    let pending_row = rows
        .iter()
        .find(|row| row.job_id.as_deref() == Some(&job_id) && row.action == "pending_approval")
        .expect("pending row");
    assert_eq!(pending_row.detail["reason"], "batch_over_limit");
}

#[test]
fn confidence_floor_is_per_item_and_applies_regardless_of_initiator() {
    let harness = Harness::new();
    let queue = harness.queue();

    let outcomes = queue
        .propose(
            vec![
                item("floor-low01", "Low", "Artist", Some(59)),
                item("floor-at001", "At", "Artist", Some(60)),
                item("floor-hi001", "Above", "Artist", Some(95)),
                item("floor-none1", "None", "Artist", None),
            ],
            Initiator::Human,
            Some("floor test".to_owned()),
        )
        .expect("propose human batch");
    assert_eq!(outcomes.len(), 4);
    match &outcomes[0] {
        ProposalOutcome::PendingApproval { reason, .. } => {
            assert_eq!(*reason, ApprovalReason::ConfidenceBelowFloor)
        }
        other => panic!("expected floor pending, got {other:?}"),
    }
    for outcome in &outcomes[1..] {
        assert!(matches!(outcome, ProposalOutcome::Queued { .. }));
    }

    let agent_outcomes = queue
        .propose(
            vec![
                item("agent-low01", "AgentLow", "Artist", Some(12)),
                item("agent-ok001", "AgentOk", "Artist", Some(60)),
            ],
            Initiator::Agent,
            None,
        )
        .expect("propose agent batch");
    match &agent_outcomes[0] {
        ProposalOutcome::PendingApproval { reason, .. } => {
            assert_eq!(*reason, ApprovalReason::ConfidenceBelowFloor)
        }
        other => panic!("expected agent floor pending, got {other:?}"),
    }
    assert!(matches!(agent_outcomes[1], ProposalOutcome::Queued { .. }));

    let rows = audit_rows(&harness.db_path);
    let low_created = rows
        .iter()
        .find(|row| row.action == "created" && row.detail["video_id"] == "floor-low01")
        .expect("human low created");
    assert_eq!(low_created.actor, "human");
    assert_eq!(low_created.detail["confidence"], 59);
    assert_eq!(low_created.detail["note"], "floor test");
    let floor_gate = rows
        .iter()
        .find(|row| row.action == "gate_confidence_floor" && row.job_id == low_created.job_id)
        .expect("floor gate");
    assert_eq!(floor_gate.detail["passed"], false);
    assert_eq!(floor_gate.detail["floor"], 60);
}

#[test]
fn custom_config_limits_are_honored() {
    let harness = Harness::new();
    let config = QueueConfig {
        confidence_floor: 80,
        max_auto_batch: 1,
        ..QueueConfig::with_music_dir(&harness.music_dir)
    };
    let queue = harness.queue_with_config(config);

    let batch = queue
        .propose(
            vec![
                item("cust-one001", "One", "Artist", Some(90)),
                item("cust-two002", "Two", "Artist", Some(90)),
            ],
            Initiator::Human,
            None,
        )
        .expect("propose over custom batch");
    for outcome in &batch {
        assert!(matches!(
            outcome,
            ProposalOutcome::PendingApproval {
                reason: ApprovalReason::BatchOverLimit,
                ..
            }
        ));
    }

    let floor = queue
        .propose(
            vec![
                item("cust-low001", "Low", "Artist", Some(79)),
                item("cust-at0002", "At", "Artist", Some(80)),
            ],
            Initiator::Agent,
            None,
        )
        .expect("propose floor");
    // Batch of 2 is over the custom max_auto_batch of 1, so both are pending
    // batch-over-limit; test the custom floor in a single-item batch instead.
    assert!(floor.iter().all(|outcome| matches!(
        outcome,
        ProposalOutcome::PendingApproval {
            reason: ApprovalReason::BatchOverLimit,
            ..
        }
    )));

    let low = queue
        .propose(
            vec![item("cust-low003", "Low", "Artist", Some(79))],
            Initiator::Human,
            None,
        )
        .expect("propose low single");
    assert!(matches!(
        low.as_slice(),
        [ProposalOutcome::PendingApproval {
            reason: ApprovalReason::ConfidenceBelowFloor,
            ..
        }]
    ));

    let at = queue
        .propose(
            vec![item("cust-at0004", "At", "Artist", Some(80))],
            Initiator::Human,
            None,
        )
        .expect("propose at single");
    assert!(matches!(at.as_slice(), [ProposalOutcome::Queued { .. }]));
}

#[test]
fn dedupe_returns_existing_jobs_for_completed_queued_active_and_pending() {
    let harness = Harness::new();
    let queue = harness.queue();

    // Completed with file still existing.
    let completed_outcome = queue
        .propose(
            vec![high("dedupe-comp1", "Done", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose completed candidate");
    let completed_id = match &completed_outcome[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    let job = queue
        .list(JobFilter::Id(completed_id.clone()))
        .expect("list job")
        .pop()
        .expect("job exists");
    queue.mark_active(&completed_id).expect("activate");
    fs::write(harness.audio_path(&job), b"mp3 bytes").expect("write output");
    let output_path = harness.audio_path(&job).to_string_lossy().into_owned();
    queue
        .mark_completed(
            &completed_id,
            &output_path,
            file_size(&harness.audio_path(&job)),
        )
        .expect("complete");

    let re_completed = queue
        .propose(
            vec![item("dedupe-comp1", "Different Title", "Other", Some(20))],
            Initiator::Agent,
            Some("duplicate completed".to_owned()),
        )
        .expect("re-propose completed");
    assert_eq!(
        re_completed,
        vec![ProposalOutcome::Completed {
            job_id: completed_id.clone(),
            output_path: output_path.clone(),
        }]
    );
    assert_eq!(
        queue.list(JobFilter::All).expect("list all").len(),
        1,
        "completed dedupe must not create a new row"
    );

    // Queued.
    let queued_outcome = queue
        .propose(
            vec![high("dedupe-queu1", "Queued", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose queued");
    let queued_id = match &queued_outcome[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    let re_queued = queue
        .propose(
            vec![high("dedupe-queu1", "Changed", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("re-propose queued");
    assert_eq!(
        re_queued,
        vec![ProposalOutcome::Queued {
            job_id: queued_id.clone()
        }]
    );

    // Active.
    queue.mark_active(&queued_id).expect("activate queued");
    let re_active = queue
        .propose(
            vec![high("dedupe-queu1", "Changed", "Artist")],
            Initiator::Agent,
            None,
        )
        .expect("re-propose active");
    assert_eq!(
        re_active,
        vec![ProposalOutcome::Queued {
            job_id: queued_id.clone()
        }]
    );

    // PendingApproval (confidence floor).
    let pending_outcome = queue
        .propose(
            vec![item("dedupe-pend1", "Weak", "Artist", Some(10))],
            Initiator::Agent,
            None,
        )
        .expect("propose pending");
    let pending_id = match &pending_outcome[0] {
        ProposalOutcome::PendingApproval { job_id, reason } => {
            assert_eq!(*reason, ApprovalReason::ConfidenceBelowFloor);
            job_id.clone()
        }
        other => panic!("expected pending, got {other:?}"),
    };
    let re_pending = queue
        .propose(
            vec![item("dedupe-pend1", "Weak again", "Artist", Some(10))],
            Initiator::Human,
            None,
        )
        .expect("re-propose pending");
    assert_eq!(
        re_pending,
        vec![ProposalOutcome::PendingApproval {
            job_id: pending_id.clone(),
            reason: ApprovalReason::ConfidenceBelowFloor,
        }]
    );

    // Each video id has exactly one persisted row.
    let conn = harness.raw_conn();
    for video_id in ["dedupe-comp1", "dedupe-queu1", "dedupe-pend1"] {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE video_id = ?1",
                [video_id],
                |row| row.get(0),
            )
            .expect("count rows for video");
        assert_eq!(count, 1, "duplicate row created for {video_id}");
    }

    let rows = audit_rows(&harness.db_path);
    let hits: Vec<_> = rows
        .iter()
        .filter(|row| row.action == "gate_dedupe" && row.detail["hit"] == true)
        .collect();
    assert_eq!(hits.len(), 4);
    assert!(hits.iter().any(|row| {
        row.job_id.as_deref() == Some(&completed_id)
            && row.detail["existing_state"] == "completed"
            && row.actor == "agent"
    }));
    assert!(hits.iter().any(|row| {
        row.job_id.as_deref() == Some(&queued_id) && row.detail["existing_state"] == "active"
    }));
    assert!(hits.iter().any(|row| {
        row.job_id.as_deref() == Some(&pending_id)
            && row.detail["existing_state"] == "pending_approval"
    }));
}

#[test]
fn duplicate_video_within_same_batch_creates_one_job() {
    let harness = Harness::new();
    let queue = harness.queue();
    let outcomes = queue
        .propose(
            vec![
                high("samebatch01", "First", "Artist"),
                high("samebatch01", "Second", "Artist"),
            ],
            Initiator::Human,
            None,
        )
        .expect("propose duplicate batch");
    assert_eq!(outcomes.len(), 2);
    let first_id = match &outcomes[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    assert_eq!(
        outcomes[1],
        ProposalOutcome::Queued {
            job_id: first_id.clone()
        }
    );
    assert_eq!(queue.list(JobFilter::All).expect("list").len(), 1);
    let rows = audit_rows(&harness.db_path);
    assert!(
        rows.iter()
            .any(|row| row.action == "gate_dedupe" && row.detail["hit"] == true)
    );
}

#[test]
fn completed_job_with_deleted_file_allows_repropose_with_new_job() {
    let harness = Harness::new();
    let queue = harness.queue();
    let first = queue
        .propose(
            vec![high("repropose01", "Song", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose");
    let first_id = match &first[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    let first_job = queue
        .list(JobFilter::Id(first_id.clone()))
        .expect("list")
        .pop()
        .expect("job");
    queue.mark_active(&first_id).expect("activate");
    let output_path = harness.audio_path(&first_job);
    fs::write(&output_path, b"content").expect("write output");
    queue
        .mark_completed(
            &first_id,
            &output_path.to_string_lossy(),
            file_size(&output_path),
        )
        .expect("complete");
    fs::remove_file(&output_path).expect("delete output file");

    let second = queue
        .propose(
            vec![high("repropose01", "Song", "Artist")],
            Initiator::Agent,
            None,
        )
        .expect("re-propose after delete");
    let second_id = match &second[0] {
        ProposalOutcome::Queued { job_id } => {
            assert_ne!(job_id, &first_id);
            job_id.clone()
        }
        other => panic!("expected new queued job, got {other:?}"),
    };
    let jobs = queue.list(JobFilter::All).expect("list all");
    assert_eq!(jobs.len(), 2);
    let old_job = jobs.iter().find(|job| job.id == first_id).expect("old job");
    let new_job = jobs
        .iter()
        .find(|job| job.id == second_id)
        .expect("new job");
    assert!(matches!(old_job.state, JobState::Completed { .. }));
    assert_eq!(new_job.state, JobState::Queued);
    assert_eq!(
        new_job.filename, old_job.filename,
        "old completed row with missing file must not force a collision suffix"
    );
}

#[test]
fn filename_collisions_between_different_videos_get_video_id_suffix() {
    let harness = Harness::new();
    let queue = harness.queue();

    let first = queue
        .propose(
            vec![high("vidA0000001", "Title", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose A");
    assert!(matches!(first[0], ProposalOutcome::Queued { .. }));
    let second = queue
        .propose(
            vec![high("vidB0000002", "Title", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose B");
    assert!(matches!(second[0], ProposalOutcome::Queued { .. }));
    let third = queue
        .propose(
            vec![high("vidC0000003", "Title", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose C");
    assert!(matches!(third[0], ProposalOutcome::Queued { .. }));

    let jobs = queue.list(JobFilter::All).expect("list");
    let filenames: Vec<_> = jobs.iter().map(|job| job.filename.as_str()).collect();
    assert_eq!(
        filenames,
        vec![
            "Artist - Title.mp3",
            "Artist - Title (vidB0000002).mp3",
            "Artist - Title (vidC0000003).mp3",
        ]
    );

    // Existing file in music_dir with the base name triggers the suffix too.
    fs::write(harness.music_dir.join("Artist - Existing.mp3"), b"old").expect("write existing");
    queue
        .propose(
            vec![high("vidD0000004", "Existing", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose existing collision");
    let job = queue
        .list(JobFilter::All)
        .expect("list")
        .into_iter()
        .find(|job| job.video_id == "vidD0000004")
        .expect("job D");
    assert_eq!(job.filename, "Artist - Existing (vidD0000004).mp3");

    // A PendingApproval job's planned filename also reserves the name.
    queue
        .propose(
            vec![item("vidE0000005", "Pending", "Artist", Some(5))],
            Initiator::Human,
            None,
        )
        .expect("propose pending");
    queue
        .propose(
            vec![high("vidF0000006", "Pending", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose colliding with pending");
    let jobs = queue.list(JobFilter::All).expect("list");
    let pending = jobs
        .iter()
        .find(|job| job.video_id == "vidE0000005")
        .expect("pending job");
    let colliding = jobs
        .iter()
        .find(|job| job.video_id == "vidF0000006")
        .expect("colliding job");
    assert_eq!(pending.filename, "Artist - Pending.mp3");
    assert_eq!(pending.state, JobState::PendingApproval);
    assert_eq!(colliding.filename, "Artist - Pending (vidF0000006).mp3");

    // Without the artist prefix the base is just the title.
    queue
        .propose(
            vec![ProposedItem {
                use_artist_in_filename: false,
                ..high("vidG0000007", "NoArtist", "Artist")
            }],
            Initiator::Human,
            None,
        )
        .expect("propose no artist");
    queue
        .propose(
            vec![ProposedItem {
                use_artist_in_filename: false,
                ..high("vidH0000008", "NoArtist", "Artist")
            }],
            Initiator::Human,
            None,
        )
        .expect("propose no artist collision");
    let jobs = queue.list(JobFilter::All).expect("list");
    assert_eq!(
        jobs.iter()
            .find(|job| job.video_id == "vidG0000007")
            .unwrap()
            .filename,
        "NoArtist.mp3"
    );
    assert_eq!(
        jobs.iter()
            .find(|job| job.video_id == "vidH0000008")
            .unwrap()
            .filename,
        "NoArtist (vidH0000008).mp3"
    );
}

#[test]
fn filename_collisions_within_same_batch_get_suffix() {
    let harness = Harness::new();
    let queue = harness.queue();
    let outcomes = queue
        .propose(
            vec![
                high("batchVid001", "Same", "Artist"),
                high("batchVid002", "Same", "Artist"),
            ],
            Initiator::Human,
            None,
        )
        .expect("propose same-batch collision");
    assert_eq!(outcomes.len(), 2);
    let jobs = queue.list(JobFilter::All).expect("list");
    assert_eq!(jobs[0].filename, "Artist - Same.mp3");
    assert_eq!(jobs[1].filename, "Artist - Same (batchVid002).mp3");
}

#[test]
fn confine_destination_rejects_escapes_and_crafted_titles_stay_inside_music_dir() {
    let harness = Harness::new();
    let root = &harness.music_dir;

    let ok = confine_destination(root, "Artist - Song.mp3").expect("valid filename");
    assert_eq!(ok, root.join("Artist - Song.mp3"));

    for bad in [
        "",
        ".",
        "..",
        "../escape.mp3",
        "..\\escape.mp3",
        "sub/escape.mp3",
        "sub\\escape.mp3",
        "/absolute.mp3",
        "C:\\absolute.mp3",
        "bad\0name.mp3",
    ] {
        assert!(
            matches!(
                confine_destination(root, bad),
                Err(Error::Confinement { .. })
            ),
            "expected confinement rejection for {bad:?}"
        );
    }

    // Directly exercise the Err branch/type.
    match confine_destination(root, "../escape.mp3") {
        Err(Error::Confinement {
            root: rejected_root,
            filename,
        }) => {
            assert_eq!(rejected_root, *root);
            assert_eq!(filename, "../escape.mp3");
        }
        other => panic!("expected Confinement error, got {other:?}"),
    }

    // Crafted title/artist traversal attempts go through the P3 sanitizer,
    // which strips separators; the computed destination must stay confined.
    let queue = harness.queue();
    let outcomes = queue
        .propose(
            vec![ProposedItem {
                video_id: "crafted0001".to_owned(),
                track_name: "../../../escape".to_owned(),
                artist_name: "..\\..\\artist".to_owned(),
                all_artists: vec!["..\\..\\artist".to_owned()],
                use_artist_in_filename: true,
                confidence: Some(90),
            }],
            Initiator::Agent,
            None,
        )
        .expect("propose crafted title");
    let job_id = match &outcomes[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued sanitized job, got {other:?}"),
    };
    let job = queue
        .list(JobFilter::Id(job_id))
        .expect("list")
        .pop()
        .expect("job");
    assert!(!job.filename.contains('/'));
    assert!(!job.filename.contains('\\'));
    let destination = destination_for_job(root, &job).expect("sanitized destination confined");
    assert!(destination.starts_with(root));
    assert_eq!(destination, root.join(&job.filename));

    // Even if a persisted job row claimed an escaping filename, the
    // re-validation helper rejects it (M3b marks such jobs Failed/confinement).
    let mut crafted_job = job.clone();
    crafted_job.filename = "../outside.mp3".to_owned();
    assert!(matches!(
        destination_for_job(root, &crafted_job),
        Err(Error::Confinement { .. })
    ));

    // Collision suffix must sanitize a hostile video_id too.
    fs::write(root.join("Artist - Evil.mp3"), b"existing").expect("write existing");
    let outcomes = queue
        .propose(
            vec![high("../evil", "Evil", "Artist")],
            Initiator::Agent,
            None,
        )
        .expect("propose hostile video id collision");
    let job_id = match &outcomes[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    let job = queue
        .list(JobFilter::Id(job_id))
        .expect("list")
        .pop()
        .expect("job");
    assert!(!job.filename.contains('/'));
    assert!(!job.filename.contains('\\'));
    assert!(destination_for_job(root, &job).is_ok());
}

#[test]
fn state_machine_legal_and_illegal_transitions() {
    let harness = Harness::new();
    let queue = harness.queue();

    // Queued -> Active -> Completed.
    let outcomes = queue
        .propose(
            vec![high("stateComp01", "Complete Me", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose");
    let job_id = match &outcomes[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };

    assert!(matches!(
        queue.mark_completed(&job_id, "/tmp/nope.mp3", 1),
        Err(Error::InvalidTransition {
            from: "queued",
            to: "completed",
            ..
        })
    ));
    assert!(matches!(
        queue.mark_failed(&job_id, "nope"),
        Err(Error::InvalidTransition {
            from: "queued",
            to: "failed",
            ..
        })
    ));
    assert!(matches!(
        queue.approve(&job_id),
        Err(Error::InvalidTransition { .. })
    ));

    queue.mark_active(&job_id).expect("queued -> active");
    let job = queue
        .list(JobFilter::Id(job_id.clone()))
        .expect("list")
        .pop()
        .expect("job");
    assert_eq!(job.state, JobState::Active);
    assert_eq!(job.progress, 0);

    assert!(matches!(
        queue.approve(&job_id),
        Err(Error::InvalidTransition {
            from: "active",
            to: "queued",
            ..
        })
    ));
    assert!(matches!(
        queue.mark_active(&job_id),
        Err(Error::InvalidTransition {
            from: "active",
            to: "active",
            ..
        })
    ));
    assert!(matches!(
        queue.set_progress(&job_id, 101),
        Err(Error::InvalidProgress { .. })
    ));
    queue.set_progress(&job_id, 50).expect("set progress");
    let job = queue
        .list(JobFilter::Id(job_id.clone()))
        .expect("list")
        .pop()
        .expect("job");
    assert_eq!(job.progress, 50);

    let output_path = harness.audio_path(&job);
    fs::write(&output_path, b"123456789").expect("write output");
    queue
        .mark_completed(
            &job_id,
            &output_path.to_string_lossy(),
            file_size(&output_path),
        )
        .expect("active -> completed");
    let completed = queue
        .list(JobFilter::Id(job_id.clone()))
        .expect("list")
        .pop()
        .expect("job");
    assert_eq!(
        completed.state,
        JobState::Completed {
            output_path: output_path.to_string_lossy().into_owned()
        }
    );
    assert_eq!(completed.progress, 0, "progress is 0 unless Active");
    let audit_before_illegal = audit_rows(&harness.db_path).len();

    // Completed -> Queued / Active / Completed are illegal through the queue.
    assert!(matches!(
        queue.approve(&job_id),
        Err(Error::InvalidTransition {
            from: "completed",
            to: "queued",
            ..
        })
    ));
    assert!(matches!(
        queue.mark_active(&job_id),
        Err(Error::InvalidTransition {
            from: "completed",
            to: "active",
            ..
        })
    ));
    assert!(matches!(
        queue.mark_completed(&job_id, "/tmp/again.mp3", 1),
        Err(Error::InvalidTransition {
            from: "completed",
            to: "completed",
            ..
        })
    ));
    assert!(matches!(
        queue.mark_failed(&job_id, "again"),
        Err(Error::InvalidTransition {
            from: "completed",
            to: "failed",
            ..
        })
    ));
    assert!(matches!(
        queue.reject(&job_id, "no"),
        Err(Error::InvalidTransition { .. })
    ));
    assert!(matches!(
        queue.set_progress(&job_id, 10),
        Err(Error::ProgressOnInactiveJob { .. })
    ));
    assert_eq!(
        audit_rows(&harness.db_path).len(),
        audit_before_illegal,
        "rejected illegal transitions must not write audit rows"
    );

    // PendingApproval -> Queued.
    let pending = queue
        .propose(
            vec![item("statePend01", "Pending", "Artist", Some(10))],
            Initiator::Agent,
            None,
        )
        .expect("propose pending");
    let pending_id = match &pending[0] {
        ProposalOutcome::PendingApproval { job_id, .. } => job_id.clone(),
        other => panic!("expected pending, got {other:?}"),
    };
    assert!(matches!(
        queue.mark_active(&pending_id),
        Err(Error::InvalidTransition {
            from: "pending_approval",
            to: "active",
            ..
        })
    ));
    assert!(matches!(
        queue.mark_completed(&pending_id, "/tmp/x.mp3", 1),
        Err(Error::InvalidTransition {
            from: "pending_approval",
            to: "completed",
            ..
        })
    ));
    queue.approve(&pending_id).expect("pending -> queued");
    let approved = queue
        .list(JobFilter::Id(pending_id.clone()))
        .expect("list")
        .pop()
        .expect("job");
    assert_eq!(approved.state, JobState::Queued);
    assert_eq!(approved.progress, 0);
    assert!(matches!(
        queue.approve(&pending_id),
        Err(Error::InvalidTransition {
            from: "queued",
            to: "queued",
            ..
        })
    ));

    // PendingApproval -> Rejected.
    let pending_reject = queue
        .propose(
            vec![item("stateRej001", "Reject Me", "Artist", Some(10))],
            Initiator::Human,
            None,
        )
        .expect("propose reject");
    let reject_id = match &pending_reject[0] {
        ProposalOutcome::PendingApproval { job_id, .. } => job_id.clone(),
        other => panic!("expected pending, got {other:?}"),
    };
    queue
        .reject(&reject_id, "wrong match")
        .expect("pending -> rejected");
    let rejected = queue
        .list(JobFilter::Id(reject_id.clone()))
        .expect("list")
        .pop()
        .expect("job");
    assert_eq!(
        rejected.state,
        JobState::Rejected {
            reason: "wrong match".to_owned()
        }
    );
    assert!(matches!(
        queue.approve(&reject_id),
        Err(Error::InvalidTransition {
            from: "rejected",
            to: "queued",
            ..
        })
    ));
    assert!(matches!(
        queue.reject(&reject_id, "again"),
        Err(Error::InvalidTransition {
            from: "rejected",
            to: "rejected",
            ..
        })
    ));

    // Queued -> Active -> Failed -> re-propose creates a new job.
    let failed = queue
        .propose(
            vec![high("stateFail01", "Fail Me", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose fail");
    let failed_id = match &failed[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    queue.mark_active(&failed_id).expect("activate");
    queue.mark_failed(&failed_id, "network").expect("fail");
    let failed_job = queue
        .list(JobFilter::Id(failed_id.clone()))
        .expect("list")
        .pop()
        .expect("job");
    assert_eq!(
        failed_job.state,
        JobState::Failed {
            reason: "network".to_owned()
        }
    );
    assert_eq!(failed_job.progress, 0);
    assert!(matches!(
        queue.mark_active(&failed_id),
        Err(Error::InvalidTransition {
            from: "failed",
            to: "active",
            ..
        })
    ));
    let reproposed = queue
        .propose(
            vec![high("stateFail01", "Fail Me", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("re-propose failed");
    let new_id = match &reproposed[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    assert_ne!(new_id, failed_id);
    let old_after = queue
        .list(JobFilter::Id(failed_id))
        .expect("list")
        .pop()
        .expect("old job");
    assert!(matches!(old_after.state, JobState::Failed { .. }));

    assert!(matches!(
        queue.approve("missing-job"),
        Err(Error::JobNotFound { .. })
    ));
    assert!(matches!(
        queue.mark_active("missing-job"),
        Err(Error::JobNotFound { .. })
    ));
}

#[test]
fn audit_completeness_for_propose_approve_complete_and_human_agent_actors() {
    let harness = Harness::new();
    let queue = harness.queue();

    let proposed = queue
        .propose(
            vec![item("auditJob001", "Weak Match", "Artist", Some(42))],
            Initiator::Agent,
            Some("agent note".to_owned()),
        )
        .expect("agent propose");
    let job_id = match &proposed[0] {
        ProposalOutcome::PendingApproval { job_id, reason } => {
            assert_eq!(*reason, ApprovalReason::ConfidenceBelowFloor);
            job_id.clone()
        }
        other => panic!("expected pending, got {other:?}"),
    };

    let rows = audit_rows(&harness.db_path);
    let creation: Vec<_> = rows
        .iter()
        .filter(|row| row.job_id.as_deref() == Some(&job_id))
        .collect();
    assert_eq!(
        creation
            .iter()
            .map(|row| row.action.as_str())
            .collect::<Vec<_>>(),
        vec![
            "created",
            "gate_confinement",
            "gate_dedupe",
            "gate_confidence_floor",
            "gate_batch_limit",
            "pending_approval",
        ]
    );
    for row in &creation {
        assert_eq!(row.actor, "agent");
        assert_rfc3339_utc(&row.ts);
        assert!(row.detail.is_object());
    }
    let created = creation[0];
    assert_eq!(created.detail["initiator"], "agent");
    assert_eq!(created.detail["note"], "agent note");
    assert_eq!(created.detail["confidence"], 42);
    assert_eq!(created.detail["video_id"], "auditJob001");
    let floor = creation
        .iter()
        .find(|row| row.action == "gate_confidence_floor")
        .expect("floor row");
    assert_eq!(floor.detail["passed"], false);
    assert_eq!(floor.detail["confidence"], 42);
    assert_eq!(floor.detail["floor"], 60);
    let dedupe = creation
        .iter()
        .find(|row| row.action == "gate_dedupe")
        .expect("dedupe row");
    assert_eq!(dedupe.detail["hit"], false);
    let batch = creation
        .iter()
        .find(|row| row.action == "gate_batch_limit")
        .expect("batch row");
    assert_eq!(batch.detail["passed"], true);
    assert_eq!(batch.detail["batch_size"], 1);
    assert_eq!(batch.detail["max_auto_batch"], 5);
    let pending = creation
        .iter()
        .find(|row| row.action == "pending_approval")
        .expect("pending row");
    assert_eq!(pending.detail["reason"], "confidence_below_floor");

    queue.approve(&job_id).expect("human approve");
    queue.mark_active(&job_id).expect("system start");
    let job = queue
        .list(JobFilter::Id(job_id.clone()))
        .expect("list")
        .pop()
        .expect("job");
    let output_path = harness.audio_path(&job);
    fs::write(&output_path, b"0123456789").expect("write output");
    let size = file_size(&output_path);
    let output_string = output_path.to_string_lossy().into_owned();
    queue
        .mark_completed(&job_id, &output_string, size)
        .expect("system complete");

    let rows = audit_rows(&harness.db_path);
    let actions = actions_for(&rows, &job_id);
    assert_eq!(
        actions,
        vec![
            "created",
            "gate_confinement",
            "gate_dedupe",
            "gate_confidence_floor",
            "gate_batch_limit",
            "pending_approval",
            "approved",
            "started",
            "completed",
        ]
    );
    let approved_row = rows
        .iter()
        .find(|row| row.action == "approved")
        .expect("approved row");
    assert_eq!(approved_row.actor, "human");
    assert_eq!(
        approved_row.detail["pending_reason"],
        "confidence_below_floor"
    );
    assert_eq!(approved_row.detail["to_state"], "queued");

    let started = rows
        .iter()
        .find(|row| row.action == "started")
        .expect("started row");
    assert_eq!(started.actor, "system");
    let completed = rows
        .iter()
        .find(|row| row.action == "completed")
        .expect("completed row");
    assert_eq!(completed.actor, "system");
    assert_eq!(completed.detail["output_path"], output_string);
    assert_eq!(completed.detail["size_bytes"], size);

    // Rejection carries reason and human actor.
    let proposed_reject = queue
        .propose(
            vec![item("auditRej001", "Reject", "Artist", Some(10))],
            Initiator::Agent,
            None,
        )
        .expect("propose reject");
    let reject_id = match &proposed_reject[0] {
        ProposalOutcome::PendingApproval { job_id, .. } => job_id.clone(),
        other => panic!("expected pending, got {other:?}"),
    };
    queue.reject(&reject_id, "bad match").expect("human reject");
    let rows = audit_rows(&harness.db_path);
    let rejected = rows
        .iter()
        .find(|row| row.job_id.as_deref() == Some(&reject_id) && row.action == "rejected")
        .expect("rejected row");
    assert_eq!(rejected.actor, "human");
    assert_eq!(rejected.detail["reason"], "bad match");

    // Human proposal records human actor; failure records reason.
    let proposed_human = queue
        .propose(
            vec![item("auditHum001", "Broken", "Artist", Some(90))],
            Initiator::Human,
            Some("human note".to_owned()),
        )
        .expect("human propose");
    let human_id = match &proposed_human[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    let rows = audit_rows(&harness.db_path);
    let human_created = rows
        .iter()
        .find(|row| row.job_id.as_deref() == Some(&human_id) && row.action == "created")
        .expect("human created");
    assert_eq!(human_created.actor, "human");
    assert_eq!(human_created.detail["note"], "human note");
    queue.mark_active(&human_id).expect("activate human job");
    queue
        .mark_failed(&human_id, "boom")
        .expect("fail human job");
    let rows = audit_rows(&harness.db_path);
    let failed = rows
        .iter()
        .find(|row| row.job_id.as_deref() == Some(&human_id) && row.action == "failed")
        .expect("failed row");
    assert_eq!(failed.actor, "system");
    assert_eq!(failed.detail["reason"], "boom");

    for row in audit_rows(&harness.db_path) {
        assert_rfc3339_utc(&row.ts);
    }
    for job in queue.list(JobFilter::All).expect("list all") {
        assert_rfc3339_utc(&job.created_at);
        assert_rfc3339_utc(&job.updated_at);
    }
}

#[test]
fn startup_recovery_requeues_active_and_missing_completed_preserves_pending_and_audit() {
    let harness = Harness::new();
    let queue = harness.queue();

    let pending_job = queue
        .propose(
            vec![item("recovPend01", "Pending", "Artist", Some(10))],
            Initiator::Agent,
            None,
        )
        .expect("propose pending");
    let pending_id = match &pending_job[0] {
        ProposalOutcome::PendingApproval { job_id, .. } => job_id.clone(),
        other => panic!("expected pending, got {other:?}"),
    };

    let active_job = queue
        .propose(
            vec![high("recovAct001", "Active", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose active");
    let active_id = match &active_job[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    queue.mark_active(&active_id).expect("activate");
    queue.set_progress(&active_id, 42).expect("progress");

    let missing_job = queue
        .propose(
            vec![high("recovMiss01", "Missing", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose missing");
    let missing_id = match &missing_job[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    let missing = queue
        .list(JobFilter::Id(missing_id.clone()))
        .expect("list")
        .pop()
        .expect("job");
    queue.mark_active(&missing_id).expect("activate missing");
    let missing_path = harness.audio_path(&missing);
    fs::write(&missing_path, b"gone soon").expect("write missing output");
    queue
        .mark_completed(
            &missing_id,
            &missing_path.to_string_lossy(),
            file_size(&missing_path),
        )
        .expect("complete missing");
    fs::remove_file(&missing_path).expect("delete output");

    let present_job = queue
        .propose(
            vec![high("recovPres01", "Present", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose present");
    let present_id = match &present_job[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    let present = queue
        .list(JobFilter::Id(present_id.clone()))
        .expect("list")
        .pop()
        .expect("job");
    queue.mark_active(&present_id).expect("activate present");
    let present_path = harness.audio_path(&present);
    fs::write(&present_path, b"still here").expect("write present output");
    queue
        .mark_completed(
            &present_id,
            &present_path.to_string_lossy(),
            file_size(&present_path),
        )
        .expect("complete present");

    let before = audit_rows(&harness.db_path);
    let started_before = before.iter().filter(|row| row.action == "started").count();
    drop(queue);

    let recovered_queue = harness.queue();
    assert!(
        recovered_queue
            .list(JobFilter::State(JobStateKind::Active))
            .expect("list active")
            .is_empty(),
        "nothing may remain Active or auto-start after recovery"
    );

    let jobs = recovered_queue.list(JobFilter::All).expect("list all");
    let by_id = |id: &str| jobs.iter().find(|job| job.id == id).expect("job");

    let pending_after = by_id(&pending_id);
    assert_eq!(pending_after.state, JobState::PendingApproval);
    assert_eq!(pending_after.progress, 0);

    let active_after = by_id(&active_id);
    assert_eq!(active_after.state, JobState::Queued);
    assert_eq!(active_after.progress, 0);

    let missing_after = by_id(&missing_id);
    assert_eq!(missing_after.state, JobState::Queued);
    assert_eq!(missing_after.progress, 0);

    let present_after = by_id(&present_id);
    assert_eq!(
        present_after.state,
        JobState::Completed {
            output_path: present_path.to_string_lossy().into_owned()
        }
    );

    let after = audit_rows(&harness.db_path);
    assert_eq!(
        &after[..before.len()],
        &before[..],
        "recovery must preserve all existing audit rows"
    );
    let new_rows: Vec<_> = after[before.len()..].iter().collect();
    assert_eq!(new_rows.len(), 2);
    for row in &new_rows {
        assert_eq!(row.action, "recovered");
        assert_eq!(row.actor, "system");
        assert_eq!(row.detail["to_state"], "queued");
    }
    let recovered_active = new_rows
        .iter()
        .find(|row| row.job_id.as_deref() == Some(&active_id))
        .expect("active recovery row");
    assert_eq!(recovered_active.detail["prior_state"], "active");
    assert_eq!(recovered_active.detail["cause"], "interrupted");
    let recovered_missing = new_rows
        .iter()
        .find(|row| row.job_id.as_deref() == Some(&missing_id))
        .expect("missing completed recovery row");
    assert_eq!(recovered_missing.detail["prior_state"], "completed");
    assert_eq!(recovered_missing.detail["cause"], "completed_file_missing");
    assert_eq!(
        recovered_missing.detail["prior_output_path"],
        missing_path.to_string_lossy().as_ref()
    );
    assert!(
        new_rows
            .iter()
            .all(|row| row.job_id.as_deref() != Some(&pending_id))
    );
    assert!(
        new_rows
            .iter()
            .all(|row| row.job_id.as_deref() != Some(&present_id))
    );

    let started_after = after.iter().filter(|row| row.action == "started").count();
    assert_eq!(
        started_after, started_before,
        "recovery must not auto-start downloads"
    );

    // Running recovery again is a no-op (no duplicate audit rows).
    recovered_queue.recover_startup().expect("second recovery");
    assert_eq!(audit_rows(&harness.db_path).len(), after.len());
}

#[test]
fn startup_recovery_handles_rows_simulated_directly_in_sqlite() {
    let harness = Harness::new();
    {
        let _store = Store::open(&harness.db_path).expect("create schema");
    }

    let gone_path = harness.music_dir.join("Gone - Song.mp3");
    let conn = Connection::open(&harness.db_path).expect("raw connection");
    conn.execute(
        "INSERT INTO jobs (
            id, video_id, track_name, artist_name, all_artists, use_artist_in_filename,
            filename, requested_by, state, output_path, reason, progress, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, 'agent', ?7, ?8, NULL, ?9, ?10, ?10)",
        rusqlite::params![
            "raw-active",
            "rawActive01",
            "Interrupted",
            "Artist",
            r#"["Artist"]"#,
            "Artist - Interrupted.mp3",
            "active",
            Option::<String>::None,
            55,
            "2026-12-19T00:00:00.000Z",
        ],
    )
    .expect("insert raw active job");
    conn.execute(
        "INSERT INTO jobs (
            id, video_id, track_name, artist_name, all_artists, use_artist_in_filename,
            filename, requested_by, state, output_path, reason, progress, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, 'human', 'completed', ?7, NULL, 0, ?8, ?8)",
        rusqlite::params![
            "raw-completed-missing",
            "rawMissed01",
            "Missing",
            "Artist",
            r#"["Artist"]"#,
            "Artist - Missing.mp3",
            gone_path.to_string_lossy(),
            "2026-12-19T00:00:00.000Z",
        ],
    )
    .expect("insert raw completed job");
    conn.execute(
        "INSERT INTO jobs (
            id, video_id, track_name, artist_name, all_artists, use_artist_in_filename,
            filename, requested_by, state, output_path, reason, progress, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, 'human', 'pending_approval', NULL, 'batch_over_limit', 0, ?7, ?7)",
        rusqlite::params![
            "raw-pending",
            "rawPend0001",
            "Pending",
            "Artist",
            r#"["Artist"]"#,
            "Artist - Pending.mp3",
            "2026-12-19T00:00:00.000Z",
        ],
    )
    .expect("insert raw pending job");
    conn.execute(
        "INSERT INTO audit (ts, actor, action, job_id, detail) VALUES (?1, 'human', 'created', 'raw-active', '{}')",
        ["2026-12-19T00:00:00.000Z"],
    )
    .expect("insert raw audit row");
    drop(conn);

    let queue = harness.queue();
    let jobs = queue.list(JobFilter::All).expect("list all");
    let state_of = |id: &str| {
        jobs.iter()
            .find(|job| job.id == id)
            .unwrap_or_else(|| panic!("missing {id}"))
            .state
            .clone()
    };
    assert_eq!(state_of("raw-active"), JobState::Queued);
    assert_eq!(state_of("raw-completed-missing"), JobState::Queued);
    assert_eq!(state_of("raw-pending"), JobState::PendingApproval);

    let rows = audit_rows(&harness.db_path);
    assert!(
        rows.iter()
            .any(|row| row.action == "created" && row.job_id.as_deref() == Some("raw-active"))
    );
    let recovered: Vec<_> = rows
        .iter()
        .filter(|row| row.action == "recovered")
        .collect();
    assert_eq!(recovered.len(), 2);
}

#[test]
fn human_only_facade_can_propose_and_list_without_approval_methods() {
    let harness = Harness::new();
    let queue = harness.queue();
    let facade = queue.facade();

    let batch: Vec<_> = (0..6)
        .map(|index| {
            high(
                &format!("facade{index:05}"),
                &format!("Facade {index}"),
                "Artist",
            )
        })
        .collect();
    let outcomes = facade
        .propose(batch, Initiator::Agent, Some("facade batch".to_owned()))
        .expect("facade propose");
    assert_eq!(outcomes.len(), 6);
    assert!(outcomes.iter().all(|outcome| matches!(
        outcome,
        ProposalOutcome::PendingApproval {
            reason: ApprovalReason::BatchOverLimit,
            ..
        }
    )));
    let pending = facade
        .list(JobFilter::State(JobStateKind::PendingApproval))
        .expect("facade list pending");
    assert_eq!(pending.len(), 6);
    assert_eq!(pending[0].requested_by, Initiator::Agent);

    // Facade and Queue share the same inner queue.
    let approved_id = pending[0].id.clone();
    queue
        .approve(&approved_id)
        .expect("human approve via Queue");
    let queued = facade
        .list(JobFilter::State(JobStateKind::Queued))
        .expect("facade sees approval");
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].id, approved_id);

    let cloned = facade.clone();
    assert_eq!(
        cloned
            .list(JobFilter::All)
            .expect("cloned facade list")
            .len(),
        6
    );

    let low = facade
        .propose(
            vec![item("facadeLow01", "Low", "Artist", Some(10))],
            Initiator::Agent,
            None,
        )
        .expect("facade low propose");
    assert!(matches!(
        low.as_slice(),
        [ProposalOutcome::PendingApproval {
            reason: ApprovalReason::ConfidenceBelowFloor,
            ..
        }]
    ));
}

#[test]
fn rate_cap_query_hook_counts_started_jobs_since_timestamp() {
    let harness = Harness::new();
    let queue = harness.queue();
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
    let ids: Vec<_> = outcomes
        .iter()
        .map(|outcome| match outcome {
            ProposalOutcome::Queued { job_id } => job_id.clone(),
            other => panic!("expected queued, got {other:?}"),
        })
        .collect();

    assert_eq!(
        queue
            .count_starts_since("1970-01-01T00:00:00.000Z")
            .expect("count starts"),
        0
    );
    queue.mark_active(&ids[0]).expect("start one");
    queue.mark_active(&ids[1]).expect("start two");
    assert_eq!(
        queue
            .count_starts_since("1970-01-01T00:00:00.000Z")
            .expect("count starts"),
        2
    );
    assert_eq!(
        queue
            .count_starts_since("2999-01-01T00:00:00.000Z")
            .expect("future count"),
        0
    );
    let started_rows = audit_rows(&harness.db_path)
        .into_iter()
        .filter(|row| row.action == "started")
        .count();
    assert_eq!(started_rows, 2);
}

#[test]
fn store_default_location_is_under_config_dir_tuneport() {
    let path = Store::default_location().expect("default store location");
    let expected_suffix = Path::new("tuneport").join("tuneport.db");
    assert!(path.ends_with(&expected_suffix));
    if let Some(config_dir) = dirs::config_dir() {
        assert!(path.starts_with(config_dir));
    }
}

#[test]
fn migration_v1_to_v2_adds_note_column_and_preserves_jobs_and_audit() {
    let harness = Harness::new();
    let db_parent = harness.db_path.parent().expect("db parent");
    fs::create_dir_all(db_parent).expect("create config dir");

    // Simulate a database created by the previous binary at schema version 1.
    let conn = Connection::open(&harness.db_path).expect("raw v1 connection");
    conn.execute_batch(
        "CREATE TABLE schema_version (
            version INTEGER PRIMARY KEY NOT NULL,
            applied_at TEXT NOT NULL
        );",
    )
    .expect("create schema_version table");
    conn.execute_batch(include_str!("../migrations/0001_init.sql"))
        .expect("apply v1 schema");
    conn.execute(
        "INSERT INTO schema_version (version, applied_at) VALUES (1, ?1)",
        ["2026-12-18T00:00:00.000Z"],
    )
    .expect("record v1");
    conn.execute(
        "INSERT INTO jobs (
            id, video_id, track_name, artist_name, all_artists, use_artist_in_filename,
            filename, requested_by, state, output_path, reason, progress, created_at, updated_at
        ) VALUES (
            'v1-pending', 'v1PendVid01', 'Old Pending', 'Artist', '[\"Artist\"]', 1,
            'Artist - Old Pending.mp3', 'agent', 'pending_approval', NULL,
            'confidence_below_floor', 0, ?1, ?1
        )",
        ["2026-12-18T00:00:00.000Z"],
    )
    .expect("insert v1 pending job");
    conn.execute(
        "INSERT INTO jobs (
            id, video_id, track_name, artist_name, all_artists, use_artist_in_filename,
            filename, requested_by, state, output_path, reason, progress, created_at, updated_at
        ) VALUES (
            'v1-queued', 'v1QueuedVid1', 'Old Queued', 'Artist', '[\"Artist\"]', 1,
            'Artist - Old Queued.mp3', 'human', 'queued', NULL, NULL, 0, ?1, ?1
        )",
        ["2026-12-18T00:00:00.000Z"],
    )
    .expect("insert v1 queued job");
    conn.execute(
        "INSERT INTO audit (ts, actor, action, job_id, detail)
         VALUES (?1, 'agent', 'created', 'v1-pending', '{\"note\":\"legacy note\"}')",
        ["2026-12-18T00:00:00.000Z"],
    )
    .expect("insert v1 audit row");
    drop(conn);

    // Opening the store applies migration 2 without touching existing rows.
    let store = Store::open(&harness.db_path).expect("open migrates v1 -> v2");
    drop(store);

    let conn = Connection::open(&harness.db_path).expect("verify connection");
    let versions: Vec<i64> = conn
        .prepare("SELECT version FROM schema_version ORDER BY version")
        .expect("prepare versions")
        .query_map([], |row| row.get(0))
        .expect("query versions")
        .map(|row| row.expect("version row"))
        .collect();
    assert_eq!(versions, vec![1, 2]);
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(jobs)")
        .expect("prepare table_info")
        .query_map([], |row| row.get::<_, String>(1))
        .expect("query columns")
        .map(|row| row.expect("column row"))
        .collect();
    assert!(columns.iter().any(|column| column == "note"), "{columns:?}");
    let stored_note: Option<String> = conn
        .query_row("SELECT note FROM jobs WHERE id = 'v1-pending'", [], |row| {
            row.get(0)
        })
        .expect("read migrated note");
    assert_eq!(stored_note, None);
    drop(conn);

    let queue = harness.queue();
    let jobs = queue.list(JobFilter::All).expect("list migrated jobs");
    assert_eq!(jobs.len(), 2);
    let pending = jobs
        .iter()
        .find(|job| job.id == "v1-pending")
        .expect("v1 pending preserved");
    assert_eq!(pending.state, JobState::PendingApproval);
    assert_eq!(pending.note, None);
    assert_eq!(
        pending.approval_reason,
        Some(ApprovalReason::ConfidenceBelowFloor)
    );
    let queued = jobs
        .iter()
        .find(|job| job.id == "v1-queued")
        .expect("v1 queued preserved");
    assert_eq!(queued.state, JobState::Queued);
    assert_eq!(queued.note, None);
    assert_eq!(queued.approval_reason, None);

    let rows = audit_rows(&harness.db_path);
    assert!(rows.iter().any(|row| {
        row.job_id.as_deref() == Some("v1-pending")
            && row.action == "created"
            && row.detail["note"] == "legacy note"
    }));

    // The migrated DB accepts new note-bearing proposals and clears
    // approval_reason once the job leaves PendingApproval.
    let outcomes = queue
        .propose(
            vec![item("v2NoteVid01", "New", "Artist", Some(10))],
            Initiator::Agent,
            Some("post-migration note".to_owned()),
        )
        .expect("propose after migration");
    let new_id = match &outcomes[0] {
        ProposalOutcome::PendingApproval { job_id, reason } => {
            assert_eq!(*reason, ApprovalReason::ConfidenceBelowFloor);
            job_id.clone()
        }
        other => panic!("expected pending, got {other:?}"),
    };
    let new_job = queue
        .list(JobFilter::Id(new_id.clone()))
        .expect("list new job")
        .pop()
        .expect("new job");
    assert_eq!(new_job.note.as_deref(), Some("post-migration note"));
    assert_eq!(
        new_job.approval_reason,
        Some(ApprovalReason::ConfidenceBelowFloor)
    );
    queue.approve(&new_id).expect("approve after migration");
    let approved = queue
        .list(JobFilter::Id(new_id))
        .expect("list approved")
        .pop()
        .expect("approved");
    assert_eq!(approved.state, JobState::Queued);
    assert_eq!(approved.note.as_deref(), Some("post-migration note"));
    assert_eq!(approved.approval_reason, None);
}

#[test]
fn note_and_approval_reason_persist_list_and_clear_across_transitions() {
    let harness = Harness::new();
    let queue = harness.queue();

    // Agent-initiated low-confidence proposal keeps its note and reason.
    let agent_outcomes = queue
        .propose(
            vec![item("noteAgent001", "Agent Low", "Artist", Some(10))],
            Initiator::Agent,
            Some("agent approval note".to_owned()),
        )
        .expect("agent propose");
    let agent_id = match &agent_outcomes[0] {
        ProposalOutcome::PendingApproval { job_id, reason } => {
            assert_eq!(*reason, ApprovalReason::ConfidenceBelowFloor);
            job_id.clone()
        }
        other => panic!("expected pending approval, got {other:?}"),
    };
    let agent_job = queue
        .list(JobFilter::Id(agent_id.clone()))
        .expect("list agent job")
        .pop()
        .expect("agent job");
    assert_eq!(agent_job.requested_by, Initiator::Agent);
    assert_eq!(agent_job.note.as_deref(), Some("agent approval note"));
    assert_eq!(
        agent_job.approval_reason,
        Some(ApprovalReason::ConfidenceBelowFloor)
    );

    // Human-initiated low-confidence proposal also keeps note + reason.
    let human_outcomes = queue
        .propose(
            vec![item("noteHuman001", "Human Low", "Artist", Some(20))],
            Initiator::Human,
            Some("human approval note".to_owned()),
        )
        .expect("human propose");
    let human_id = match &human_outcomes[0] {
        ProposalOutcome::PendingApproval { job_id, reason } => {
            assert_eq!(*reason, ApprovalReason::ConfidenceBelowFloor);
            job_id.clone()
        }
        other => panic!("expected pending approval, got {other:?}"),
    };
    let human_job = queue
        .list(JobFilter::Id(human_id.clone()))
        .expect("list human job")
        .pop()
        .expect("human job");
    assert_eq!(human_job.requested_by, Initiator::Human);
    assert_eq!(human_job.note.as_deref(), Some("human approval note"));
    assert_eq!(
        human_job.approval_reason,
        Some(ApprovalReason::ConfidenceBelowFloor)
    );

    // Batch-over-limit jobs all surface BatchOverLimit and the shared note.
    let batch_items: Vec<_> = (0..6)
        .map(|index| {
            high(
                &format!("noteBatch{index:03}"),
                &format!("Batch {index}"),
                "Artist",
            )
        })
        .collect();
    let batch_outcomes = queue
        .propose(batch_items, Initiator::Agent, Some("batch note".to_owned()))
        .expect("batch propose");
    let batch_ids: Vec<_> = batch_outcomes
        .iter()
        .map(|outcome| match outcome {
            ProposalOutcome::PendingApproval { job_id, reason } => {
                assert_eq!(*reason, ApprovalReason::BatchOverLimit);
                job_id.clone()
            }
            other => panic!("expected BatchOverLimit, got {other:?}"),
        })
        .collect();
    for id in &batch_ids {
        let job = queue
            .list(JobFilter::Id(id.clone()))
            .expect("list batch job")
            .pop()
            .expect("batch job");
        assert_eq!(job.note.as_deref(), Some("batch note"));
        assert_eq!(job.approval_reason, Some(ApprovalReason::BatchOverLimit));
    }
    let pending_jobs = queue
        .list(JobFilter::State(JobStateKind::PendingApproval))
        .expect("list pending");
    assert_eq!(pending_jobs.len(), 8);
    assert!(pending_jobs.iter().all(|job| job.approval_reason.is_some()));

    // Queued jobs keep the note and have no approval reason.
    let queued_outcomes = queue
        .propose(
            vec![high("noteQueued01", "Queued", "Artist")],
            Initiator::Human,
            Some("queued note".to_owned()),
        )
        .expect("queued propose");
    let queued_id = match &queued_outcomes[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    let queued_job = queue
        .list(JobFilter::Id(queued_id.clone()))
        .expect("list queued job")
        .pop()
        .expect("queued job");
    assert_eq!(queued_job.note.as_deref(), Some("queued note"));
    assert_eq!(queued_job.approval_reason, None);

    // Dedupe of a pending job returns the existing job and preserves its
    // original note/approval_reason; no duplicate row is created.
    let dedupe = queue
        .propose(
            vec![item("noteAgent001", "Changed", "Artist", Some(5))],
            Initiator::Human,
            Some("new note ignored".to_owned()),
        )
        .expect("dedupe pending");
    assert_eq!(
        dedupe,
        vec![ProposalOutcome::PendingApproval {
            job_id: agent_id.clone(),
            reason: ApprovalReason::ConfidenceBelowFloor,
        }]
    );
    let agent_after_dedupe = queue
        .list(JobFilter::Id(agent_id.clone()))
        .expect("list after dedupe")
        .pop()
        .expect("agent job");
    assert_eq!(
        agent_after_dedupe.note.as_deref(),
        Some("agent approval note")
    );
    assert_eq!(
        agent_after_dedupe.approval_reason,
        Some(ApprovalReason::ConfidenceBelowFloor)
    );

    // Approve -> Queued clears approval_reason, preserves note; completion
    // preserves both invariants (reason None, note kept).
    queue.approve(&agent_id).expect("approve agent job");
    let approved = queue
        .list(JobFilter::Id(agent_id.clone()))
        .expect("list approved")
        .pop()
        .expect("approved job");
    assert_eq!(approved.state, JobState::Queued);
    assert_eq!(approved.note.as_deref(), Some("agent approval note"));
    assert_eq!(approved.approval_reason, None);
    queue.mark_active(&agent_id).expect("activate approved");
    let active = queue
        .list(JobFilter::Id(agent_id.clone()))
        .expect("list active")
        .pop()
        .expect("active job");
    assert_eq!(active.approval_reason, None);
    let output_path = harness.audio_path(&active);
    fs::write(&output_path, b"mp3").expect("write output");
    queue
        .mark_completed(
            &agent_id,
            &output_path.to_string_lossy(),
            file_size(&output_path),
        )
        .expect("complete approved");
    let completed = queue
        .list(JobFilter::Id(agent_id.clone()))
        .expect("list completed")
        .pop()
        .expect("completed job");
    assert!(matches!(completed.state, JobState::Completed { .. }));
    assert_eq!(completed.note.as_deref(), Some("agent approval note"));
    assert_eq!(completed.approval_reason, None);

    // Reject -> Rejected clears approval_reason, preserves note.
    queue
        .reject(&human_id, "not the right match")
        .expect("reject human job");
    let rejected = queue
        .list(JobFilter::Id(human_id))
        .expect("list rejected")
        .pop()
        .expect("rejected job");
    assert_eq!(
        rejected.state,
        JobState::Rejected {
            reason: "not the right match".to_owned()
        }
    );
    assert_eq!(rejected.note.as_deref(), Some("human approval note"));
    assert_eq!(rejected.approval_reason, None);

    // Batch jobs approve/reject clean their reason while retaining note.
    queue.approve(&batch_ids[0]).expect("approve batch job");
    let approved_batch = queue
        .list(JobFilter::Id(batch_ids[0].clone()))
        .expect("list approved batch")
        .pop()
        .expect("approved batch job");
    assert_eq!(approved_batch.approval_reason, None);
    assert_eq!(approved_batch.note.as_deref(), Some("batch note"));
    queue
        .reject(&batch_ids[1], "too many")
        .expect("reject batch job");
    let rejected_batch = queue
        .list(JobFilter::Id(batch_ids[1].clone()))
        .expect("list rejected batch")
        .pop()
        .expect("rejected batch job");
    assert_eq!(rejected_batch.approval_reason, None);
    assert_eq!(rejected_batch.note.as_deref(), Some("batch note"));

    // Audit rows are unchanged in shape/count: one `created` row per job, each
    // carrying the note (dedupe adds only its normal gate row, no new job).
    let rows = audit_rows(&harness.db_path);
    assert_eq!(rows.iter().filter(|row| row.action == "created").count(), 9);
    let created_notes: Vec<_> = rows
        .iter()
        .filter(|row| row.action == "created")
        .filter_map(|row| row.detail["note"].as_str())
        .collect();
    assert!(created_notes.contains(&"agent approval note"));
    assert!(created_notes.contains(&"human approval note"));
    assert!(created_notes.contains(&"batch note"));
    assert!(created_notes.contains(&"queued note"));

    // Raw column check: note persisted in jobs table (not only in audit).
    let conn = harness.raw_conn();
    let stored: Option<String> = conn
        .query_row("SELECT note FROM jobs WHERE id = ?1", [&queued_id], |row| {
            row.get(0)
        })
        .expect("read jobs.note");
    assert_eq!(stored.as_deref(), Some("queued note"));
    let stored_reason: Option<String> = conn
        .query_row(
            "SELECT reason FROM jobs WHERE id = ?1",
            [&queued_id],
            |row| row.get(0),
        )
        .expect("read jobs.reason");
    assert_eq!(stored_reason, None);
}

#[test]
fn reconfigure_updates_floor_and_batch_for_subsequent_proposals_and_facade() {
    let harness = Harness::new();
    let queue = harness.queue();
    let facade = queue.facade();

    // Existing queued job must be unaffected by later config changes.
    let baseline = queue
        .propose(
            vec![high("reconfBase01", "Baseline", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("baseline propose");
    let baseline_id = match &baseline[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };

    let stricter = QueueConfig {
        confidence_floor: 80,
        max_auto_batch: 2,
        ..harness.config.clone()
    };
    queue
        .reconfigure(stricter.clone())
        .expect("reconfigure stricter");
    assert_eq!(queue.config(), stricter);

    // 75 was above the old floor (60) but is below the new floor (80).
    let low = queue
        .propose(
            vec![item("reconfLow01", "Low", "Artist", Some(75))],
            Initiator::Agent,
            None,
        )
        .expect("propose low");
    assert!(matches!(
        low.as_slice(),
        [ProposalOutcome::PendingApproval {
            reason: ApprovalReason::ConfidenceBelowFloor,
            ..
        }]
    ));

    // Facade shares the same live config: a 3-item batch now exceeds 2.
    let batch: Vec<_> = (0..3)
        .map(|index| {
            high(
                &format!("reconfBat{index:03}"),
                &format!("Batch {index}"),
                "Artist",
            )
        })
        .collect();
    let outcomes = facade
        .propose(batch, Initiator::Agent, None)
        .expect("facade propose");
    assert_eq!(outcomes.len(), 3);
    assert!(outcomes.iter().all(|outcome| matches!(
        outcome,
        ProposalOutcome::PendingApproval {
            reason: ApprovalReason::BatchOverLimit,
            ..
        }
    )));

    let baseline_after = queue
        .list(JobFilter::Id(baseline_id))
        .expect("list baseline")
        .pop()
        .expect("baseline job");
    assert_eq!(baseline_after.state, JobState::Queued);

    // More permissive values apply immediately to the next proposals.
    let permissive = QueueConfig {
        confidence_floor: 60,
        max_auto_batch: 5,
        ..harness.config.clone()
    };
    queue
        .reconfigure(permissive.clone())
        .expect("reconfigure permissive");
    assert_eq!(queue.config(), permissive);
    let at_old_floor = facade
        .propose(
            vec![item("reconfAt001", "At Floor", "Artist", Some(75))],
            Initiator::Human,
            None,
        )
        .expect("propose after relaxing");
    assert!(matches!(
        at_old_floor.as_slice(),
        [ProposalOutcome::Queued { .. }]
    ));
}

#[test]
fn reconfigure_rejects_invalid_values_without_changing_config() {
    let harness = Harness::new();
    let queue = harness.queue();
    let original = queue.config();

    let invalid_configs = [
        (
            QueueConfig {
                music_dir: PathBuf::new(),
                ..original.clone()
            },
            "music_dir",
        ),
        (
            QueueConfig {
                confidence_floor: 101,
                ..original.clone()
            },
            "confidence_floor",
        ),
        (
            QueueConfig {
                max_auto_batch: 0,
                ..original.clone()
            },
            "max_auto_batch",
        ),
        (
            QueueConfig {
                hourly_download_cap: 0,
                ..original.clone()
            },
            "hourly_download_cap",
        ),
        (
            QueueConfig {
                concurrent_downloads: 0,
                ..original.clone()
            },
            "concurrent_downloads",
        ),
    ];

    for (config, expected_field) in invalid_configs {
        let error = queue
            .reconfigure(config.clone())
            .expect_err("invalid config must be rejected");
        assert!(
            matches!(
                &error,
                Error::InvalidQueueConfig { field, .. } if *field == expected_field
            ),
            "unexpected error for {expected_field}: {error:?}"
        );
        assert_eq!(
            queue.config(),
            original,
            "rejected reconfigure must not change active config"
        );

        let store = Store::open(&harness.db_path).expect("open store for invalid open test");
        match Queue::open(store, config) {
            Err(Error::InvalidQueueConfig { field, .. }) => {
                assert_eq!(field, expected_field)
            }
            Err(other) => panic!("unexpected open error for {expected_field}: {other}"),
            Ok(_) => panic!("Queue::open must reject invalid {expected_field}"),
        }
    }
}

#[test]
fn reconfigure_music_dir_changes_collision_planning_and_destination_root() {
    let harness = Harness::new();
    let queue = harness.queue();
    let old_job = queue
        .propose(
            vec![high("reconfOld01", "Old", "Artist")],
            Initiator::Human,
            None,
        )
        .expect("propose old")
        .into_iter()
        .next()
        .expect("one outcome");
    let old_id = match old_job {
        ProposalOutcome::Queued { job_id } => job_id,
        other => panic!("expected queued, got {other:?}"),
    };

    let new_music_dir = harness
        .music_dir
        .parent()
        .expect("temp root")
        .join("new-music");
    fs::create_dir_all(&new_music_dir).expect("create new music dir");
    fs::write(new_music_dir.join("Artist - Song.mp3"), b"already here")
        .expect("write colliding file");

    queue
        .reconfigure(QueueConfig {
            music_dir: new_music_dir.clone(),
            ..queue.config()
        })
        .expect("reconfigure music dir");

    // Collision planning reads the new music_dir immediately.
    let colliding = queue
        .propose(
            vec![high("reconfVid01", "Song", "Artist")],
            Initiator::Agent,
            None,
        )
        .expect("propose colliding");
    let colliding_id = match &colliding[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("expected queued, got {other:?}"),
    };
    let colliding_job = queue
        .list(JobFilter::Id(colliding_id))
        .expect("list colliding")
        .pop()
        .expect("colliding job");
    assert_eq!(colliding_job.filename, "Artist - Song (reconfVid01).mp3");
    assert_eq!(
        destination_for_job(&new_music_dir, &colliding_job).expect("confined"),
        new_music_dir.join(&colliding_job.filename)
    );

    // The pre-existing job keeps its filename/state; destination computation
    // for queued work uses the current confinement root.
    let old_after = queue
        .list(JobFilter::Id(old_id))
        .expect("list old")
        .pop()
        .expect("old job");
    assert_eq!(old_after.state, JobState::Queued);
    assert_eq!(old_after.filename, "Artist - Old.mp3");
    assert_eq!(
        destination_for_job(&new_music_dir, &old_after).expect("confined"),
        new_music_dir.join("Artist - Old.mp3")
    );
}
