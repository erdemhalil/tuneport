//! Download queue executor (`specs/05-queue.md`): FIFO dispatch with bounded
//! concurrency, gate 5 rolling-hour rate cap, confinement re-validation, real
//! progress forwarding, and audited state transitions.
//!
//! Lifecycle: constructing an [`Executor`] never starts anything. The app
//! calls [`Executor::start`] (background loop) only once the UI is up and the
//! user can see the queue; tests and one-shot callers use
//! [`Executor::run_until_idle`]. [`Executor::shutdown`] stops dispatching and
//! aborts in-flight downloads (their `Active` rows are returned to `Queued` by
//! startup recovery on the next [`Queue::open`]).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use tokio::sync::{broadcast, mpsc};
use tokio::task::{JoinHandle, JoinSet};

use crate::error::{Error, Result, redact_urls};
use crate::model::{DownloadJob, JobFilter, JobStateKind};
use crate::queue::{CONFINEMENT_FAILURE_REASON, Queue, destination_for_job};
use crate::store::format_timestamp;

/// Rolling-hour window for gate 5.
const RATE_WINDOW_HOURS: i64 = 1;
/// How often the background loop re-checks the rate window while jobs wait.
const RATE_LIMIT_RECHECK_INTERVAL: Duration = Duration::from_millis(250);
/// Capacity of the in-process progress broadcast channel.
const PROGRESS_EVENT_CAPACITY: usize = 256;

/// Progress callback passed to [`Downloader::download_mp3`].
///
/// The YouTube client forwards the underlying crate's `0.0..=1.0` download
/// fraction from its worker thread, so the callback is `Send + Sync +
/// 'static`. The executor's implementation only touches an atomic and a
/// non-blocking channel send; it never blocks the worker thread or holds the
/// SQLite lock.
pub type ProgressCallback = Box<dyn Fn(f64) + Send + Sync + 'static>;

/// Minimal downloader interface consumed by [`Executor`].
///
/// Production uses the real [`crate::youtube::Youtube`] client (implemented
/// below); unit tests use an instrumented test double (the one sanctioned
/// fake per `specs/05-queue.md`). The trait exposes only the single operation
/// the executor calls.
#[async_trait]
pub trait Downloader: Send + Sync {
    /// Download the audio for `video_id` as an MP3 at `dest` (a full path
    /// computed by the executor from the confined job filename), forwarding
    /// the client's `0.0..=1.0` progress fraction to `progress`. Returns the
    /// path of the written file.
    async fn download_mp3(
        &self,
        video_id: &str,
        dest: &Path,
        progress: ProgressCallback,
    ) -> Result<PathBuf>;
}

/// Production adapter for the M1 YouTube client: resolve the bare video id to
/// metadata, then download the 320 kbps MP3 through [`crate::youtube::Youtube`].
#[async_trait]
impl Downloader for crate::youtube::Youtube {
    async fn download_mp3(
        &self,
        video_id: &str,
        dest: &Path,
        progress: ProgressCallback,
    ) -> Result<PathBuf> {
        let video = self.resolve(video_id).await?;
        let dest = dest.to_path_buf();
        let callback = move |fraction: f64| progress(fraction);
        crate::youtube::Youtube::download_mp3(self, &video, dest, callback).await
    }
}

/// Whole-percent progress event published on the executor's in-process
/// broadcast channel for subscribers (the M6 UI).
///
/// Events are emitted only for real whole-percent changes while the job is
/// `Active` (`floor(clamp(fraction, 0.0, 1.0) * 100)`), deduplicated and
/// monotonic per job. On successful completion a final `progress: 100` event
/// is published if the callback had not already reported 100. A job whose
/// downloader never invokes the callback emits no intermediate events.
///
/// The persisted job row follows the M3a invariant (`progress` is reset to 0
/// when a job leaves `Active`); subscribers retain the last event they saw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressEvent {
    /// The job this progress belongs to.
    pub job_id: String,
    /// Whole-percent progress in `0..=100`.
    pub progress: u8,
}

/// Snapshot of gate 5 state for the UI so it can render "waiting for rate
/// window" per job (`specs/05-queue.md`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutorStatus {
    /// Number of executor starts (`started` audit rows) in the rolling hour.
    pub starts_in_window: u64,
    /// Configured `hourly_download_cap` (50 by default).
    pub hourly_download_cap: u32,
    /// True while the rolling-hour cap is saturated.
    pub rate_limited: bool,
    /// FIFO ids of `Queued` jobs held back by the cap; empty unless
    /// `rate_limited` is true.
    pub waiting_job_ids: Vec<String>,
}

struct ExecutorInner {
    queue: Queue,
    downloader: Arc<dyn Downloader>,
    events: broadcast::Sender<ProgressEvent>,
    shutdown: AtomicBool,
    shutdown_notify: tokio::sync::Notify,
    driver_running: AtomicBool,
}

/// Download queue executor over a shared [`Queue`].
///
/// Dispatch consumes only `Queued` jobs from the queue in FIFO order, at most
/// `concurrent_downloads` in flight, and starts at most `hourly_download_cap`
/// jobs per rolling hour (gate 5, counted from `started` audit rows).
///
/// Cloning is cheap and shares the same executor state/event channel.
#[derive(Clone)]
pub struct Executor {
    inner: Arc<ExecutorInner>,
}

enum DispatchOutcome {
    Idle,
    InFlight,
    RateLimited,
    Shutdown,
}

/// Guards a running driver loop (background `start` or `run_until_idle`).
struct DriverGuard<'a> {
    flag: &'a AtomicBool,
    armed: bool,
}

impl<'a> DriverGuard<'a> {
    fn acquire(flag: &'a AtomicBool) -> Result<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self { flag, armed: true })
            .map_err(|_| Error::ExecutorAlreadyRunning)
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for DriverGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.flag.store(false, Ordering::Release);
        }
    }
}

/// Resets the driver flag when the spawned background task ends (including on
/// cancellation/panic).
struct OwnedDriverGuard {
    inner: Arc<ExecutorInner>,
}

impl Drop for OwnedDriverGuard {
    fn drop(&mut self) {
        self.inner.driver_running.store(false, Ordering::Release);
    }
}

impl Executor {
    /// Creates an executor over the shared queue and downloader. Does not
    /// spawn tasks, start downloads, or touch the store; recovered `Queued`
    /// jobs wait until the app explicitly starts the executor.
    pub fn new(queue: Queue, downloader: Arc<dyn Downloader>) -> Self {
        let (events, _) = broadcast::channel(PROGRESS_EVENT_CAPACITY);
        Self {
            inner: Arc::new(ExecutorInner {
                queue,
                downloader,
                events,
                shutdown: AtomicBool::new(false),
                shutdown_notify: tokio::sync::Notify::new(),
                driver_running: AtomicBool::new(false),
            }),
        }
    }

    /// Subscribes to whole-percent progress events. Progress delivery is
    /// best-effort: if the receiver lags it observes
    /// `broadcast::error::RecvError::Lagged`; a closed channel never affects
    /// downloads.
    pub fn subscribe(&self) -> broadcast::Receiver<ProgressEvent> {
        self.inner.events.subscribe()
    }

    /// Reads gate 5 status from the store (`started` audit rows in the last
    /// rolling hour) and, when saturated, lists the `Queued` jobs waiting for
    /// the window to free in FIFO order.
    pub fn status(&self) -> Result<ExecutorStatus> {
        let config = self.inner.queue.config();
        let since = rate_window_start(OffsetDateTime::now_utc());
        let starts_in_window = self.inner.queue.count_starts_since(&since)?;
        let rate_limited = starts_in_window >= u64::from(config.hourly_download_cap);
        let waiting_job_ids = if rate_limited {
            self.inner
                .queue
                .list(JobFilter::State(JobStateKind::Queued))?
                .into_iter()
                .map(|job| job.id)
                .collect()
        } else {
            Vec::new()
        };
        Ok(ExecutorStatus {
            starts_in_window,
            hourly_download_cap: config.hourly_download_cap,
            rate_limited,
            waiting_job_ids,
        })
    }

    /// Requests the background loop to stop dispatching and abort in-flight
    /// downloads. In-flight jobs remain `Active` in the store and are
    /// returned to `Queued` by startup recovery on the next [`Queue::open`].
    pub fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::Release);
        self.inner.shutdown_notify.notify_one();
    }

    /// Explicitly starts the background executor loop on the current Tokio
    /// runtime and returns its join handle. Call only once the UI is up so
    /// the user can see queued/recovered jobs before they start.
    ///
    /// Returns [`Error::ExecutorAlreadyRunning`] if a driver is already
    /// active and [`Error::ExecutorNoRuntime`] outside a Tokio runtime.
    pub fn start(self: &Arc<Self>) -> Result<JoinHandle<()>> {
        let guard = DriverGuard::acquire(&self.inner.driver_running)?;
        let runtime =
            tokio::runtime::Handle::try_current().map_err(|_| Error::ExecutorNoRuntime)?;
        let executor = Arc::clone(self);
        let handle = runtime.spawn(async move {
            let _guard = OwnedDriverGuard {
                inner: Arc::clone(&executor.inner),
            };
            executor.run_background().await;
        });
        guard.disarm();
        Ok(handle)
    }

    /// Drives dispatch and waits for in-flight downloads until no further job
    /// can start right now: the queue has no `Active`/dispatchable `Queued`
    /// work, or every remaining `Queued` job is waiting for the gate 5 rate
    /// window. Rate-limited jobs stay `Queued` and this returns `Ok(())`
    /// without sleeping for the window.
    ///
    /// Returns [`Error::ExecutorAlreadyRunning`] if the background loop (or
    /// another driver call) is active.
    pub async fn run_until_idle(&self) -> Result<()> {
        let _guard = DriverGuard::acquire(&self.inner.driver_running)?;
        let mut tasks = JoinSet::new();
        loop {
            if self.inner.shutdown.load(Ordering::Acquire) {
                abort_tasks(&mut tasks).await;
                return Ok(());
            }
            let outcome = match self.dispatch_available(&mut tasks) {
                Ok(outcome) => outcome,
                Err(error) => {
                    abort_tasks(&mut tasks).await;
                    return Err(error);
                }
            };
            match outcome {
                DispatchOutcome::Shutdown => {
                    abort_tasks(&mut tasks).await;
                    return Ok(());
                }
                DispatchOutcome::Idle | DispatchOutcome::RateLimited if tasks.is_empty() => {
                    return Ok(());
                }
                DispatchOutcome::Idle
                | DispatchOutcome::InFlight
                | DispatchOutcome::RateLimited => {
                    tokio::select! {
                        joined = tasks.join_next() => {
                            if let Some(result) = joined {
                                log_join_result(result);
                            }
                        }
                        _ = self.inner.shutdown_notify.notified() => {}
                    }
                }
            }
        }
    }

    /// Spawns as many eligible `Queued` jobs as capacity and the gate 5 rate
    /// cap allow, FIFO. Returns the state after filling available slots.
    ///
    /// The live queue config is read on every slot check so
    /// [`Queue::reconfigure`] applies to the next dispatch without a restart:
    /// `concurrent_downloads` bounds in-flight tasks, `hourly_download_cap`
    /// is checked before each start, and `music_dir` is snapshotted for each
    /// dispatched job's confinement/destination. Lowering concurrency below
    /// the current in-flight count never cancels running tasks; no new jobs
    /// start until the count drops below the new limit.
    fn dispatch_available(&self, tasks: &mut JoinSet<()>) -> Result<DispatchOutcome> {
        loop {
            if self.inner.shutdown.load(Ordering::Acquire) {
                return Ok(DispatchOutcome::Shutdown);
            }
            let config = self.inner.queue.config();
            let capacity = config.concurrent_downloads;
            if capacity == 0 {
                return Ok(DispatchOutcome::Idle);
            }
            if tasks.len() >= capacity {
                return Ok(DispatchOutcome::InFlight);
            }
            let queued = self
                .inner
                .queue
                .list(JobFilter::State(JobStateKind::Queued))?;
            let Some(job) = queued.into_iter().next() else {
                return Ok(if tasks.is_empty() {
                    DispatchOutcome::Idle
                } else {
                    DispatchOutcome::InFlight
                });
            };

            // Gate 5: at most `hourly_download_cap` starts per rolling hour,
            // counted from `started` audit rows (starts, not completions).
            let starts = self
                .inner
                .queue
                .count_starts_since(&rate_window_start(OffsetDateTime::now_utc()))?;
            if starts >= u64::from(config.hourly_download_cap) {
                return Ok(DispatchOutcome::RateLimited);
            }

            // Claim the job: Queued -> Active (writes the `started` audit row
            // that gate 5 counts).
            match self.inner.queue.mark_active(&job.id) {
                Ok(()) => {}
                Err(Error::JobNotFound { .. } | Error::InvalidTransition { .. }) => {
                    tracing::warn!(
                        job_id = %job.id,
                        "queued job changed before dispatch; skipping"
                    );
                    continue;
                }
                Err(error) => return Err(error),
            }

            // Gate 1 defense in depth: recompute the destination from the
            // current music_dir + the persisted job fields and fail closed.
            let music_dir = config.music_dir;
            let destination = match destination_for_job(&music_dir, &job) {
                Ok(destination) => destination,
                Err(error) => {
                    tracing::warn!(
                        job_id = %job.id,
                        error = %error,
                        "destination failed confinement re-validation; marking job failed"
                    );
                    self.inner
                        .queue
                        .mark_failed(&job.id, CONFINEMENT_FAILURE_REASON)?;
                    continue;
                }
            };

            let executor = self.clone();
            tasks.spawn(async move {
                executor.run_job(job, destination, music_dir).await;
            });
        }
    }

    async fn run_background(self: Arc<Self>) {
        let mut tasks = JoinSet::new();
        loop {
            if self.inner.shutdown.load(Ordering::Acquire) {
                abort_tasks(&mut tasks).await;
                return;
            }
            let outcome = match self.dispatch_available(&mut tasks) {
                Ok(outcome) => outcome,
                Err(error) => {
                    tracing::error!(error = %error, "executor dispatch failed; retrying");
                    tokio::select! {
                        _ = tokio::time::sleep(RATE_LIMIT_RECHECK_INTERVAL) => {}
                        _ = self.inner.shutdown_notify.notified() => {}
                    }
                    continue;
                }
            };
            match outcome {
                DispatchOutcome::Shutdown => {
                    abort_tasks(&mut tasks).await;
                    return;
                }
                DispatchOutcome::Idle | DispatchOutcome::RateLimited if tasks.is_empty() => {
                    if matches!(outcome, DispatchOutcome::RateLimited) {
                        tokio::select! {
                            _ = self.inner.queue.work_notify().notified() => {}
                            _ = self.inner.shutdown_notify.notified() => {}
                            _ = tokio::time::sleep(RATE_LIMIT_RECHECK_INTERVAL) => {}
                        }
                    } else {
                        tokio::select! {
                            _ = self.inner.queue.work_notify().notified() => {}
                            _ = self.inner.shutdown_notify.notified() => {}
                        }
                    }
                }
                DispatchOutcome::Idle
                | DispatchOutcome::InFlight
                | DispatchOutcome::RateLimited => {
                    let rate_limited = matches!(outcome, DispatchOutcome::RateLimited);
                    tokio::select! {
                        joined = tasks.join_next() => {
                            if let Some(result) = joined {
                                log_join_result(result);
                            }
                        }
                        _ = self.inner.queue.work_notify().notified() => {}
                        _ = self.inner.shutdown_notify.notified() => {}
                        _ = tokio::time::sleep(RATE_LIMIT_RECHECK_INTERVAL), if rate_limited => {}
                    }
                }
            }
        }
    }

    async fn run_job(&self, job: DownloadJob, destination: PathBuf, music_dir: PathBuf) {
        let job_id = job.id.clone();
        if let Err(source) = tokio::fs::create_dir_all(&music_dir).await {
            let reason = redact_urls(
                &Error::Io {
                    path: music_dir,
                    source,
                }
                .to_string(),
            );
            tracing::warn!(
                job_id = %job_id,
                reason = %reason,
                "could not create music directory; failing job"
            );
            self.fail_job(&job_id, &reason);
            return;
        }

        let (progress_tx, mut progress_rx) = mpsc::unbounded_channel::<u8>();
        let last_percent = Arc::new(AtomicU8::new(0));
        let callback_last = Arc::clone(&last_percent);
        let callback: ProgressCallback = Box::new(move |fraction| {
            let Some(percent) = fraction_to_percent(fraction) else {
                return;
            };
            // Keep only forward whole-percent changes; the atomic CAS makes
            // duplicate/out-of-order callbacks no-ops without blocking or
            // touching SQLite.
            let mut previous = callback_last.load(Ordering::Acquire);
            loop {
                if percent <= previous {
                    return;
                }
                match callback_last.compare_exchange(
                    previous,
                    percent,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        let _ = progress_tx.send(percent);
                        return;
                    }
                    Err(actual) => {
                        previous = actual;
                        if percent <= previous {
                            return;
                        }
                    }
                }
            }
        });

        let download = self
            .inner
            .downloader
            .download_mp3(&job.video_id, &destination, callback);
        tokio::pin!(download);
        let mut progress_open = true;
        let result = loop {
            tokio::select! {
                result = &mut download => break result,
                percent = progress_rx.recv(), if progress_open => match percent {
                    Some(percent) => self.publish_progress(&job_id, percent),
                    None => progress_open = false,
                }
            }
        };
        while let Ok(percent) = progress_rx.try_recv() {
            self.publish_progress(&job_id, percent);
        }

        match result {
            Ok(returned_path) => match verify_output(&destination, &returned_path).await {
                Ok(size_bytes) => {
                    let output_path = destination.to_string_lossy().into_owned();
                    match self
                        .inner
                        .queue
                        .mark_completed(&job_id, &output_path, size_bytes)
                    {
                        Ok(()) => {
                            if last_percent.load(Ordering::Acquire) < 100 {
                                let _ = self.inner.events.send(ProgressEvent {
                                    job_id: job_id.clone(),
                                    progress: 100,
                                });
                            }
                            tracing::info!(
                                job_id = %job_id,
                                output_path = %output_path,
                                size_bytes,
                                "download job completed"
                            );
                        }
                        Err(error) => {
                            tracing::error!(
                                job_id = %job_id,
                                error = %error,
                                "failed to record job completion"
                            );
                        }
                    }
                }
                Err(reason) => {
                    tracing::warn!(
                        job_id = %job_id,
                        reason = %reason,
                        "downloader returned an unusable output"
                    );
                    self.fail_job(&job_id, &reason);
                }
            },
            Err(error) => {
                let reason = redact_urls(&error.to_string());
                tracing::warn!(
                    job_id = %job_id,
                    reason = %reason,
                    "download job failed"
                );
                self.fail_job(&job_id, &reason);
            }
        }
    }

    fn publish_progress(&self, job_id: &str, percent: u8) {
        match self.inner.queue.set_progress(job_id, percent) {
            Ok(()) => {
                let _ = self.inner.events.send(ProgressEvent {
                    job_id: job_id.to_owned(),
                    progress: percent,
                });
            }
            Err(error) => {
                tracing::warn!(
                    job_id,
                    percent,
                    error = %error,
                    "failed to persist progress; continuing download"
                );
            }
        }
    }

    fn fail_job(&self, job_id: &str, reason: &str) {
        let sanitized = redact_urls(reason);
        match self.inner.queue.mark_failed(job_id, &sanitized) {
            Ok(()) => {}
            Err(error) => {
                tracing::error!(
                    job_id,
                    error = %error,
                    "failed to record job failure"
                );
            }
        }
    }
}

fn rate_window_start(now: OffsetDateTime) -> String {
    format_timestamp(now - time::Duration::hours(RATE_WINDOW_HOURS))
}

fn fraction_to_percent(fraction: f64) -> Option<u8> {
    if !fraction.is_finite() {
        return None;
    }
    let clamped = fraction.clamp(0.0, 1.0);
    Some((clamped * 100.0).floor() as u8)
}

/// Validates the downloader's returned path against the confined destination
/// and returns the written file's size in bytes.
async fn verify_output(destination: &Path, returned: &Path) -> std::result::Result<u64, String> {
    if returned != destination {
        let expected = tokio::fs::canonicalize(destination)
            .await
            .map_err(|error| {
                format!(
                    "output file at {} is unavailable: {error}",
                    destination.display()
                )
            })?;
        let actual = tokio::fs::canonicalize(returned).await.map_err(|error| {
            format!(
                "downloader returned an inaccessible path {}: {error}",
                returned.display()
            )
        })?;
        if expected != actual {
            return Err("downloader returned a path outside the confined destination".to_owned());
        }
    }
    let metadata = tokio::fs::metadata(destination).await.map_err(|error| {
        format!(
            "output file at {} is unavailable: {error}",
            destination.display()
        )
    })?;
    if !metadata.is_file() {
        return Err(format!(
            "output path {} is not a file",
            destination.display()
        ));
    }
    Ok(metadata.len())
}

async fn abort_tasks(tasks: &mut JoinSet<()>) {
    tasks.abort_all();
    while let Some(result) = tasks.join_next().await {
        log_join_result(result);
    }
}

fn log_join_result(result: std::result::Result<(), tokio::task::JoinError>) {
    if let Err(error) = result
        && !error.is_cancelled()
    {
        tracing::error!(error = %error, "download task failed unexpectedly");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fraction_to_percent_floors_and_clamps_while_ignoring_non_finite() {
        assert_eq!(fraction_to_percent(f64::NAN), None);
        assert_eq!(fraction_to_percent(f64::INFINITY), None);
        assert_eq!(fraction_to_percent(f64::NEG_INFINITY), None);
        assert_eq!(fraction_to_percent(-0.5), Some(0));
        assert_eq!(fraction_to_percent(0.0), Some(0));
        assert_eq!(fraction_to_percent(0.10), Some(10));
        assert_eq!(fraction_to_percent(0.104), Some(10));
        assert_eq!(fraction_to_percent(0.50), Some(50));
        assert_eq!(fraction_to_percent(0.999), Some(99));
        assert_eq!(fraction_to_percent(1.0), Some(100));
        assert_eq!(fraction_to_percent(1.5), Some(100));
    }
}
