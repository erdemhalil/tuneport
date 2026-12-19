//! In-process download queue, guardrail gates, approval state machine, and
//! startup recovery (`specs/05-queue.md`).
//!
//! `Queue` is the single entry point for work and owns the human-only
//! approval methods. `QueueFacade` exposes only proposal + query methods so
//! MCP (M5) never receives a type with `approve`/`reject`.

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};

use rusqlite::Connection;
use serde_json::json;
use uuid::Uuid;

use crate::error::{Error, Result};
use crate::filename::{build_mp3_filename, sanitize_track_filename};
use crate::model::{
    ApprovalReason, DownloadJob, Initiator, JobFilter, JobState, JobStateKind, ProposalOutcome,
    ProposedItem,
};
use crate::store::{
    Store, StoredJob, insert_audit, insert_job, load_job, load_jobs, load_jobs_by_video,
    now_rfc3339, outcome_for_existing, update_job, update_job_progress,
};

pub const DEFAULT_CONFIDENCE_FLOOR: u8 = 60;
pub const DEFAULT_MAX_AUTO_BATCH: usize = 5;
pub const DEFAULT_HOURLY_DOWNLOAD_CAP: u32 = 50;
pub const DEFAULT_CONCURRENT_DOWNLOADS: usize = 2;

/// Fixed failure reason recorded when the executor rejects a destination
/// that escapes `music_dir` (`specs/05-queue.md`, gate 1).
pub const CONFINEMENT_FAILURE_REASON: &str = "confinement";

/// Default music directory (`{home_dir}/Music/Tuneport`), shared by
/// [`QueueConfig::default`] and [`crate::Config::default`].
pub(crate) fn default_music_dir() -> PathBuf {
    dirs::home_dir()
        .map(|home| home.join("Music").join("Tuneport"))
        .unwrap_or_else(|| PathBuf::from("Music").join("Tuneport"))
}

/// Queue settings (`specs/01-architecture.md` config keys, queue subset).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueConfig {
    pub music_dir: PathBuf,
    pub confidence_floor: u8,
    pub max_auto_batch: usize,
    pub hourly_download_cap: u32,
    pub concurrent_downloads: usize,
}

impl QueueConfig {
    /// Builds queue settings with the spec defaults and an explicit music
    /// directory (the confinement root).
    pub fn with_music_dir(music_dir: impl Into<PathBuf>) -> Self {
        Self {
            music_dir: music_dir.into(),
            ..Self::default()
        }
    }

    /// Rejects values that would make the queue or executor ill-defined:
    /// an empty `music_dir`, `confidence_floor > 100`, or zero
    /// `max_auto_batch`/`hourly_download_cap`/`concurrent_downloads`.
    pub fn validate(&self) -> Result<()> {
        let invalid =
            |field: &'static str, detail: String| Error::InvalidQueueConfig { field, detail };
        if self.music_dir.as_os_str().is_empty() {
            return Err(invalid(
                "music_dir",
                "music directory must not be empty".to_owned(),
            ));
        }
        if self.confidence_floor > 100 {
            return Err(invalid(
                "confidence_floor",
                format!("must be in 0..=100 (got {})", self.confidence_floor),
            ));
        }
        if self.max_auto_batch == 0 {
            return Err(invalid("max_auto_batch", "must be at least 1".to_owned()));
        }
        if self.hourly_download_cap == 0 {
            return Err(invalid(
                "hourly_download_cap",
                "must be at least 1".to_owned(),
            ));
        }
        if self.concurrent_downloads == 0 {
            return Err(invalid(
                "concurrent_downloads",
                "must be at least 1".to_owned(),
            ));
        }
        Ok(())
    }
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            music_dir: default_music_dir(),
            confidence_floor: DEFAULT_CONFIDENCE_FLOOR,
            max_auto_batch: DEFAULT_MAX_AUTO_BATCH,
            hourly_download_cap: DEFAULT_HOURLY_DOWNLOAD_CAP,
            concurrent_downloads: DEFAULT_CONCURRENT_DOWNLOADS,
        }
    }
}

struct QueueInner {
    store: Store,
    config: RwLock<QueueConfig>,
    /// Wakes the executor loop when new `Queued` work becomes available
    /// (proposals accepted as `Queued`, human approvals) or when
    /// [`Queue::reconfigure`] changes dispatch limits. Never carries data;
    /// the executor always re-reads the store and current config.
    work_notify: tokio::sync::Notify,
}

/// The single in-process download queue. Every download enters through
/// [`Queue::propose`]; `approve`/`reject` live only here (gate 6).
///
/// Cloning shares the same in-process queue and store connection.
#[derive(Clone)]
pub struct Queue {
    inner: Arc<QueueInner>,
}

/// Proposal + query facade for callers that must not approve or reject jobs
/// (the MCP server in M5, and read/propose UI paths).
///
/// The app holds `Queue` and hands `QueueFacade` to MCP. This type has no
/// `approve`, `reject`, or executor-transition methods in its public API:
///
/// ```compile_fail
/// use tuneport_core::QueueFacade;
/// fn agent_cannot_approve(facade: &QueueFacade, job_id: &str) {
///     let _ = facade.approve(job_id);
/// }
/// ```
///
/// ```compile_fail
/// use tuneport_core::QueueFacade;
/// fn agent_cannot_reject(facade: &QueueFacade, job_id: &str) {
///     let _ = facade.reject(job_id, "not allowed");
/// }
/// ```
#[derive(Clone)]
pub struct QueueFacade {
    inner: Arc<QueueInner>,
}

impl Queue {
    /// Opens the queue over an already-open [`Store`] and immediately runs
    /// [`Queue::recover_startup`] (interrupted `Active` jobs and `Completed`
    /// jobs whose file vanished return to `Queued`; `PendingApproval`
    /// survives). Nothing is auto-started.
    pub fn open(store: Store, config: QueueConfig) -> Result<Self> {
        config.validate()?;
        let queue = Self {
            inner: Arc::new(QueueInner {
                store,
                config: RwLock::new(config),
                work_notify: tokio::sync::Notify::new(),
            }),
        };
        queue.recover_startup()?;
        Ok(queue)
    }

    /// Returns a snapshot of the current queue/executor settings (including
    /// the confinement root, concurrency, and rolling-hour rate cap).
    pub fn config(&self) -> QueueConfig {
        self.inner.config()
    }

    /// Applies new queue/executor settings without restarting the queue,
    /// the executor, or the shared [`QueueFacade`].
    ///
    /// Subsequent [`Queue::propose`] calls immediately use the new
    /// `music_dir`, `confidence_floor`, and `max_auto_batch` for confinement,
    /// dedupe/filename planning, and the floor/batch gates. The executor
    /// reads the new `hourly_download_cap`, `concurrent_downloads`, and
    /// `music_dir` on its next dispatch check (and is woken immediately).
    /// Existing jobs keep their state, filename, and note; `Queued` jobs use
    /// the new `music_dir` when claimed, in-flight downloads are neither
    /// cancelled nor moved if `concurrent_downloads` drops below the current
    /// in-flight count (no new jobs start until in-flight falls below the
    /// new limit), and the rolling-hour start cap is evaluated against the
    /// new `hourly_download_cap` on the next check. Audit rows and the
    /// state machine are unchanged.
    ///
    /// Invalid values (empty `music_dir`, `confidence_floor > 100`, zero
    /// batch/cap/concurrency) are rejected without changing the active
    /// config. On Settings save the app should call `config.save().await?`,
    /// `queue.reconfigure(config.to_queue_config())?`, and update the MCP
    /// `LiveConfig` snapshot.
    pub fn reconfigure(&self, config: QueueConfig) -> Result<()> {
        config.validate()?;
        {
            let mut guard = self
                .inner
                .config
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = config;
        }
        self.inner.work_notify.notify_one();
        tracing::info!("queue configuration updated");
        Ok(())
    }

    /// Executor wakeup handle: notified when new `Queued` work arrives.
    pub(crate) fn work_notify(&self) -> &tokio::sync::Notify {
        &self.inner.work_notify
    }

    /// Returns the proposal + query facade without approval powers.
    pub fn facade(&self) -> QueueFacade {
        QueueFacade {
            inner: Arc::clone(&self.inner),
        }
    }

    /// The only way work enters the system (`specs/05-queue.md`). Applies all
    /// gates in order and returns one outcome per input item.
    pub fn propose(
        &self,
        items: Vec<ProposedItem>,
        initiator: Initiator,
        note: Option<String>,
    ) -> Result<Vec<ProposalOutcome>> {
        self.inner.propose(items, initiator, note)
    }

    /// Human-only approval: `PendingApproval` -> `Queued`.
    pub fn approve(&self, job_id: &str) -> Result<()> {
        self.inner.store.with_tx(|tx| {
            let now = now_rfc3339();
            let stored = load_required(tx, job_id)?;
            let next = JobState::Queued;
            validate_transition(job_id, &stored.job.state, &next)?;
            let previous_pending_reason = stored.pending_reason;
            let mut job = stored.job;
            job.state = next;
            job.progress = 0;
            job.approval_reason = None;
            job.updated_at = now.clone();
            update_job(tx, &job, None)?;
            insert_audit(
                tx,
                &now,
                Initiator::Human.as_str(),
                "approved",
                Some(job_id),
                &json!({
                    "pending_reason": previous_pending_reason.map(ApprovalReason::as_str),
                    "to_state": "queued",
                }),
            )?;
            Ok(())
        })?;
        self.inner.work_notify.notify_one();
        Ok(())
    }

    /// Human-only rejection: `PendingApproval` -> `Rejected { reason }`.
    pub fn reject(&self, job_id: &str, reason: &str) -> Result<()> {
        self.inner.store.with_tx(|tx| {
            let now = now_rfc3339();
            let stored = load_required(tx, job_id)?;
            let next = JobState::Rejected {
                reason: reason.to_owned(),
            };
            validate_transition(job_id, &stored.job.state, &next)?;
            let previous_pending_reason = stored.pending_reason;
            let mut job = stored.job;
            job.state = next;
            job.progress = 0;
            job.approval_reason = None;
            job.updated_at = now.clone();
            update_job(tx, &job, None)?;
            insert_audit(
                tx,
                &now,
                Initiator::Human.as_str(),
                "rejected",
                Some(job_id),
                &json!({
                    "reason": reason,
                    "pending_reason": previous_pending_reason.map(ApprovalReason::as_str),
                    "to_state": "rejected",
                }),
            )?;
            Ok(())
        })
    }

    /// Executor hook (M3b): `Queued` -> `Active`.
    pub fn mark_active(&self, job_id: &str) -> Result<()> {
        self.inner.store.with_tx(|tx| {
            let now = now_rfc3339();
            let stored = load_required(tx, job_id)?;
            let next = JobState::Active;
            validate_transition(job_id, &stored.job.state, &next)?;
            let mut job = stored.job;
            job.state = next;
            job.progress = 0;
            job.approval_reason = None;
            job.updated_at = now.clone();
            update_job(tx, &job, None)?;
            insert_audit(
                tx,
                &now,
                "system",
                "started",
                Some(job_id),
                &json!({ "from_state": "queued", "to_state": "active" }),
            )?;
            Ok(())
        })
    }

    /// Executor hook (M3b): `Active` -> `Completed { output_path }`, with the
    /// file size recorded in the audit detail.
    pub fn mark_completed(&self, job_id: &str, output_path: &str, size_bytes: u64) -> Result<()> {
        self.inner.store.with_tx(|tx| {
            let now = now_rfc3339();
            let stored = load_required(tx, job_id)?;
            let next = JobState::Completed {
                output_path: output_path.to_owned(),
            };
            validate_transition(job_id, &stored.job.state, &next)?;
            let mut job = stored.job;
            job.state = next;
            job.progress = 0;
            job.approval_reason = None;
            job.updated_at = now.clone();
            update_job(tx, &job, None)?;
            insert_audit(
                tx,
                &now,
                "system",
                "completed",
                Some(job_id),
                &json!({
                    "output_path": output_path,
                    "size_bytes": size_bytes,
                }),
            )?;
            Ok(())
        })
    }

    /// Executor hook (M3b): `Active` -> `Failed { reason }`.
    pub fn mark_failed(&self, job_id: &str, reason: &str) -> Result<()> {
        self.inner.store.with_tx(|tx| {
            let now = now_rfc3339();
            let stored = load_required(tx, job_id)?;
            let next = JobState::Failed {
                reason: reason.to_owned(),
            };
            validate_transition(job_id, &stored.job.state, &next)?;
            let mut job = stored.job;
            job.state = next;
            job.progress = 0;
            job.approval_reason = None;
            job.updated_at = now.clone();
            update_job(tx, &job, None)?;
            insert_audit(
                tx,
                &now,
                "system",
                "failed",
                Some(job_id),
                &json!({ "reason": reason }),
            )?;
            Ok(())
        })
    }

    /// Executor hook (M3b): records real whole-percent progress for an
    /// `Active` job. Progress is not a state transition, so it updates the job
    /// row without adding audit rows.
    pub fn set_progress(&self, job_id: &str, progress: u8) -> Result<()> {
        if progress > 100 {
            return Err(Error::InvalidProgress {
                job_id: job_id.to_owned(),
                progress,
            });
        }
        self.inner.store.with_tx(|tx| {
            let stored = load_required(tx, job_id)?;
            if !matches!(stored.job.state, JobState::Active) {
                return Err(Error::ProgressOnInactiveJob {
                    job_id: job_id.to_owned(),
                    state: JobStateKind::from(&stored.job.state).as_str(),
                });
            }
            update_job_progress(tx, job_id, progress, &now_rfc3339())
        })
    }

    /// Startup recovery (`specs/05-queue.md`): `Active` -> `Queued`,
    /// `Completed` whose output file no longer exists -> `Queued`;
    /// `PendingApproval` survives. Each changed job gets an audit row; nothing
    /// auto-starts. Called automatically by [`Queue::open`].
    pub fn recover_startup(&self) -> Result<()> {
        self.inner.store.with_tx(|tx| {
            let stored_jobs = load_jobs(tx, &JobFilter::All)?;
            let now = now_rfc3339();
            let mut recovered = 0usize;
            for stored in stored_jobs {
                let transition = match &stored.job.state {
                    JobState::Active => Some(("active", "interrupted", None)),
                    JobState::Completed { output_path } if !Path::new(output_path).is_file() => {
                        Some((
                            "completed",
                            "completed_file_missing",
                            Some(output_path.clone()),
                        ))
                    }
                    _ => None,
                };
                let Some((prior_state, cause, prior_output_path)) = transition else {
                    continue;
                };
                let mut job = stored.job;
                job.state = JobState::Queued;
                job.progress = 0;
                job.approval_reason = None;
                job.updated_at = now.clone();
                update_job(tx, &job, None)?;
                insert_audit(
                    tx,
                    &now,
                    "system",
                    "recovered",
                    Some(&job.id),
                    &json!({
                        "prior_state": prior_state,
                        "prior_output_path": prior_output_path,
                        "cause": cause,
                        "to_state": "queued",
                    }),
                )?;
                recovered += 1;
            }
            if recovered > 0 {
                tracing::info!(
                    recovered,
                    "startup recovery returned jobs to the queue (not auto-started)"
                );
            }
            Ok(())
        })
    }

    /// Lists jobs matching `filter` in creation order (FIFO for the executor).
    pub fn list(&self, filter: JobFilter) -> Result<Vec<DownloadJob>> {
        self.inner.list(filter)
    }

    /// Counts executor starts in a time window; M3b uses this for gate 5.
    pub fn count_starts_since(&self, since_rfc3339: &str) -> Result<u64> {
        self.inner.store.count_starts_since(since_rfc3339)
    }
}

impl QueueFacade {
    /// Proposal entry point for agents/UI paths; applies every gate of
    /// `specs/05-queue.md` unchanged.
    pub fn propose(
        &self,
        items: Vec<ProposedItem>,
        initiator: Initiator,
        note: Option<String>,
    ) -> Result<Vec<ProposalOutcome>> {
        self.inner.propose(items, initiator, note)
    }

    /// Reads jobs matching `filter`.
    pub fn list(&self, filter: JobFilter) -> Result<Vec<DownloadJob>> {
        self.inner.list(filter)
    }
}

impl QueueInner {
    fn config(&self) -> QueueConfig {
        self.config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn propose(
        &self,
        items: Vec<ProposedItem>,
        initiator: Initiator,
        note: Option<String>,
    ) -> Result<Vec<ProposalOutcome>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }

        // Snapshot the live config once so every gate in this batch sees the
        // same settings even if `reconfigure` runs concurrently.
        let config = self.config();
        let batch_size = items.len();
        let batch_over_limit = batch_size > config.max_auto_batch;
        let note_text = note.as_deref();

        let outcomes = self.store.with_tx(|tx| {
            let mut reserved = collect_reserved_names(tx, &config.music_dir)?;
            let mut outcomes = Vec::with_capacity(batch_size);

            for item in &items {
                let now = now_rfc3339();
                let base = base_filename(item);

                // Gate 1: confinement. The destination is computed here from
                // music_dir + the P3 filename; callers never supply a path.
                // The sanitizer makes escape unreachable; fail closed if it
                // ever does happen (M3b re-validates before writing).
                let _base_destination = confine_destination(&config.music_dir, &base)?;

                // Gate 2: dedupe against Completed file still present, then
                // Queued / Active / PendingApproval for the same video_id.
                if let Some(existing) = find_dedupe_target(tx, &item.video_id)? {
                    insert_audit(
                        tx,
                        &now,
                        initiator.as_str(),
                        "gate_confinement",
                        Some(&existing.job.id),
                        &json!({ "passed": true, "filename": &base }),
                    )?;
                    insert_audit(
                        tx,
                        &now,
                        initiator.as_str(),
                        "gate_dedupe",
                        Some(&existing.job.id),
                        &json!({
                            "hit": true,
                            "video_id": &item.video_id,
                            "existing_state": JobStateKind::from(&existing.job.state).as_str(),
                            "note": note_text,
                            "confidence": item.confidence,
                        }),
                    )?;
                    outcomes.push(outcome_for_existing(&existing)?);
                    continue;
                }

                // Different video mapping to an existing filename (including
                // another job in this same transaction or an existing file in
                // music_dir) gets the ` ({video_id})` suffix before `.mp3`.
                let filename = plan_filename(&reserved, &base, &item.video_id);
                let _destination = confine_destination(&config.music_dir, &filename)?;

                // Gates 3 and 4. Confidence floor applies regardless of who
                // proposed. A batch over max_auto_batch forces every new item
                // of that batch into PendingApproval / BatchOverLimit; reason
                // BatchOverLimit takes precedence over the floor reason while
                // both decisions are audited.
                let below_floor = item
                    .confidence
                    .is_some_and(|confidence| confidence < config.confidence_floor);

                let job_id = Uuid::new_v4().to_string();
                let (state, pending_reason, outcome) = if batch_over_limit {
                    (
                        JobState::PendingApproval,
                        Some(ApprovalReason::BatchOverLimit),
                        ProposalOutcome::PendingApproval {
                            job_id: job_id.clone(),
                            reason: ApprovalReason::BatchOverLimit,
                        },
                    )
                } else if below_floor {
                    (
                        JobState::PendingApproval,
                        Some(ApprovalReason::ConfidenceBelowFloor),
                        ProposalOutcome::PendingApproval {
                            job_id: job_id.clone(),
                            reason: ApprovalReason::ConfidenceBelowFloor,
                        },
                    )
                } else {
                    (
                        JobState::Queued,
                        None,
                        ProposalOutcome::Queued {
                            job_id: job_id.clone(),
                        },
                    )
                };

                let job = DownloadJob {
                    id: job_id,
                    video_id: item.video_id.clone(),
                    track_name: item.track_name.clone(),
                    artist_name: item.artist_name.clone(),
                    all_artists: item.all_artists.clone(),
                    use_artist_in_filename: item.use_artist_in_filename,
                    filename: filename.clone(),
                    requested_by: initiator,
                    note: note.clone(),
                    approval_reason: pending_reason,
                    state,
                    progress: 0,
                    created_at: now.clone(),
                    updated_at: now.clone(),
                };
                insert_job(tx, &job, pending_reason)?;
                reserved.insert(filename_key(&job.filename));

                insert_audit(
                    tx,
                    &now,
                    initiator.as_str(),
                    "created",
                    Some(&job.id),
                    &json!({
                        "video_id": &job.video_id,
                        "track_name": &job.track_name,
                        "artist_name": &job.artist_name,
                        "all_artists": &job.all_artists,
                        "use_artist_in_filename": job.use_artist_in_filename,
                        "filename": &job.filename,
                        "initiator": initiator.as_str(),
                        "note": note_text,
                        "confidence": item.confidence,
                        "batch_size": batch_size,
                    }),
                )?;
                insert_audit(
                    tx,
                    &now,
                    initiator.as_str(),
                    "gate_confinement",
                    Some(&job.id),
                    &json!({ "passed": true, "filename": &job.filename }),
                )?;
                insert_audit(
                    tx,
                    &now,
                    initiator.as_str(),
                    "gate_dedupe",
                    Some(&job.id),
                    &json!({ "hit": false, "video_id": &job.video_id }),
                )?;
                insert_audit(
                    tx,
                    &now,
                    initiator.as_str(),
                    "gate_confidence_floor",
                    Some(&job.id),
                    &json!({
                        "confidence": item.confidence,
                        "floor": config.confidence_floor,
                        "passed": !below_floor,
                    }),
                )?;
                insert_audit(
                    tx,
                    &now,
                    initiator.as_str(),
                    "gate_batch_limit",
                    Some(&job.id),
                    &json!({
                        "batch_size": batch_size,
                        "max_auto_batch": config.max_auto_batch,
                        "passed": !batch_over_limit,
                    }),
                )?;
                let (initial_action, initial_detail) = match &job.state {
                    JobState::Queued => (
                        "queued",
                        json!({ "reason": "auto_accepted", "to_state": "queued" }),
                    ),
                    JobState::PendingApproval => (
                        "pending_approval",
                        json!({
                            "reason": pending_reason.map(ApprovalReason::as_str),
                            "to_state": "pending_approval",
                        }),
                    ),
                    _ => {
                        return Err(Error::InvalidStoredState {
                            job_id: job.id.clone(),
                            detail: "proposal produced an unexpected initial state".to_owned(),
                        });
                    }
                };
                insert_audit(
                    tx,
                    &now,
                    initiator.as_str(),
                    initial_action,
                    Some(&job.id),
                    &initial_detail,
                )?;

                outcomes.push(outcome);
            }

            Ok(outcomes)
        })?;
        if outcomes
            .iter()
            .any(|outcome| matches!(outcome, ProposalOutcome::Queued { .. }))
        {
            self.work_notify.notify_one();
        }
        Ok(outcomes)
    }

    fn list(&self, filter: JobFilter) -> Result<Vec<DownloadJob>> {
        self.store.with_conn(|conn| {
            Ok(load_jobs(conn, &filter)?
                .into_iter()
                .map(|stored| stored.job)
                .collect())
        })
    }
}

fn base_filename(item: &ProposedItem) -> String {
    build_mp3_filename(
        &item.track_name,
        &item.artist_name,
        &item.all_artists,
        Some(item.use_artist_in_filename),
    )
}

fn filename_key(filename: &str) -> String {
    filename.to_lowercase()
}

fn suffixed_filename(base: &str, video_id: &str, attempt: usize) -> String {
    let stem = base.strip_suffix(".mp3").unwrap_or(base);
    let sanitized_video_id = sanitize_track_filename(video_id);
    let safe_id = if sanitized_video_id.is_empty() {
        "video"
    } else {
        sanitized_video_id.as_str()
    };
    if attempt == 1 {
        format!("{stem} ({safe_id}).mp3")
    } else {
        format!("{stem} ({safe_id}-{attempt}).mp3")
    }
}

fn plan_filename(reserved: &HashSet<String>, base: &str, video_id: &str) -> String {
    if !reserved.contains(&filename_key(base)) {
        return base.to_owned();
    }
    let mut attempt = 1usize;
    loop {
        let candidate = suffixed_filename(base, video_id, attempt);
        if !reserved.contains(&filename_key(&candidate)) {
            return candidate;
        }
        attempt += 1;
    }
}

fn collect_reserved_names(conn: &Connection, music_dir: &Path) -> Result<HashSet<String>> {
    let mut reserved = HashSet::new();
    for stored in load_jobs(conn, &JobFilter::All)? {
        let keep = match &stored.job.state {
            JobState::PendingApproval | JobState::Queued | JobState::Active => true,
            JobState::Completed { output_path } => Path::new(output_path).is_file(),
            JobState::Failed { .. } | JobState::Rejected { .. } => false,
        };
        if keep {
            reserved.insert(filename_key(&stored.job.filename));
        }
    }

    match fs::read_dir(music_dir) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(|source| Error::Io {
                    path: music_dir.to_path_buf(),
                    source,
                })?;
                let name = entry.file_name();
                let name = name.to_string_lossy();
                reserved.insert(filename_key(&name));
            }
        }
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(Error::Io {
                path: music_dir.to_path_buf(),
                source,
            });
        }
    }

    Ok(reserved)
}

fn find_dedupe_target(conn: &Connection, video_id: &str) -> Result<Option<StoredJob>> {
    let candidates = load_jobs_by_video(conn, video_id)?;
    if let Some(completed) = candidates.iter().find(|stored| {
        matches!(
            &stored.job.state,
            JobState::Completed { output_path } if Path::new(output_path).is_file()
        )
    }) {
        return Ok(Some(completed.clone()));
    }
    Ok(candidates.into_iter().find(|stored| {
        matches!(
            stored.job.state,
            JobState::PendingApproval | JobState::Queued | JobState::Active
        )
    }))
}

fn load_required(conn: &Connection, job_id: &str) -> Result<StoredJob> {
    load_job(conn, job_id)?.ok_or_else(|| Error::JobNotFound {
        job_id: job_id.to_owned(),
    })
}

fn validate_transition(job_id: &str, from: &JobState, to: &JobState) -> Result<()> {
    let legal = matches!(
        (from, to),
        (JobState::PendingApproval, JobState::Queued)
            | (JobState::PendingApproval, JobState::Rejected { .. })
            | (JobState::Queued, JobState::Active)
            | (JobState::Active, JobState::Completed { .. })
            | (JobState::Active, JobState::Failed { .. })
    );
    if legal {
        Ok(())
    } else {
        Err(Error::InvalidTransition {
            job_id: job_id.to_owned(),
            from: JobStateKind::from(from).as_str(),
            to: JobStateKind::from(to).as_str(),
        })
    }
}

/// Computes and confines the destination for a job's planned filename.
/// Used by the M3b executor to re-validate before writing (defense in depth).
pub fn destination_for_job(music_dir: &Path, job: &DownloadJob) -> Result<PathBuf> {
    confine_destination(music_dir, &job.filename)
}

/// Joins `music_dir` with a single-component filename and rejects anything
/// that could escape the confinement root (`..`, separators, absolute paths,
/// NUL bytes, or a lexically normalized result outside `music_dir`).
pub fn confine_destination(music_dir: &Path, filename: &str) -> Result<PathBuf> {
    let reject = || Error::Confinement {
        root: music_dir.to_path_buf(),
        filename: filename.to_owned(),
    };

    if filename.is_empty()
        || filename.contains('\0')
        || filename.contains('/')
        || filename.contains('\\')
    {
        return Err(reject());
    }
    let mut components = Path::new(filename).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(name)), None) if !name.is_empty() => {}
        _ => return Err(reject()),
    }

    let root = normalize_lexical(music_dir);
    let destination = normalize_lexical(&music_dir.join(filename));
    if !destination.starts_with(&root) || destination == root {
        return Err(reject());
    }
    Ok(music_dir.join(filename))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if normalized.file_name().is_some() {
                    normalized.pop();
                } else if !normalized.has_root() {
                    normalized.push("..");
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}
