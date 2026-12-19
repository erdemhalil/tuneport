//! SQLite persistence for the download queue and audit log.
//!
//! Schema ownership lives in `specs/05-queue.md`: `jobs`, `audit`, and
//! `schema_version`, opened through `rusqlite` with bundled SQLite in WAL
//! mode. Migrations are ordered SQL scripts embedded in the binary; there is
//! no ORM. Secrets (Spotify tokens) never live in this database.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde_json::Value;

use crate::error::{Error, Result};
use crate::model::{
    ApprovalReason, DownloadJob, Initiator, JobFilter, JobState, JobStateKind, ProposalOutcome,
};

/// Embedded, ordered migrations. Append new entries; never edit applied ones.
struct Migration {
    version: i64,
    name: &'static str,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "0001_init",
        sql: include_str!("../migrations/0001_init.sql"),
    },
    Migration {
        version: 2,
        name: "0002_job_note",
        sql: include_str!("../migrations/0002_job_note.sql"),
    },
];

const SCHEMA_VERSION_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS schema_version (
    version INTEGER PRIMARY KEY NOT NULL,
    applied_at TEXT NOT NULL
);
";

/// Internal view of a persisted job row, including the approval reason stored
/// in the `reason` column while the job is `PendingApproval`.
#[derive(Clone)]
pub(crate) struct StoredJob {
    pub job: DownloadJob,
    pub pending_reason: Option<ApprovalReason>,
}

/// SQLite-backed store. All access is serialized through the mutex so every
/// queue operation sees one consistent connection.
pub struct Store {
    conn: Mutex<Connection>,
    path: PathBuf,
}

impl fmt::Debug for Store {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Store")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Store {
    /// Resolves the architecture path `{config_dir}/tuneport/tuneport.db`.
    pub fn default_location() -> Result<PathBuf> {
        let config_dir = dirs::config_dir().ok_or(Error::ConfigDirUnavailable)?;
        Ok(config_dir.join("tuneport").join("tuneport.db"))
    }

    /// Opens (creating if needed) the database at `path`, enables WAL mode,
    /// and applies any pending embedded migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| Error::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }

        let mut conn = Connection::open(&path).map_err(|source| db_err("open database", source))?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|source| db_err("set busy timeout", source))?;

        let mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .map_err(|source| db_err("enable WAL mode", source))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(Error::WalModeNotEnabled { path, mode });
        }
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(|source| db_err("enable foreign keys", source))?;

        run_migrations(&mut conn)?;

        Ok(Self {
            conn: Mutex::new(conn),
            path,
        })
    }

    /// Opens the database at the architecture path.
    pub fn open_default() -> Result<Self> {
        Self::open(Self::default_location()?)
    }

    /// The database file backing this store.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Counts executor starts (`started` audit rows) at or after
    /// `since_rfc3339`. Used by the M3b executor for gate 5 (rolling-hour
    /// rate cap); timestamps use a fixed-width RFC 3339 UTC format so string
    /// comparison matches chronological order.
    pub fn count_starts_since(&self, since_rfc3339: &str) -> Result<u64> {
        self.with_conn(|conn| count_starts_since(conn, since_rfc3339))
    }

    pub(crate) fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self.conn.lock().map_err(|_| Error::StoreLockPoisoned)?;
        f(&conn)
    }

    pub(crate) fn with_tx<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut conn = self.conn.lock().map_err(|_| Error::StoreLockPoisoned)?;
        let tx = conn
            .transaction()
            .map_err(|source| db_err("begin transaction", source))?;
        let value = f(&tx)?;
        tx.commit()
            .map_err(|source| db_err("commit transaction", source))?;
        Ok(value)
    }
}

fn run_migrations(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(SCHEMA_VERSION_TABLE_SQL)
        .map_err(|source| db_err("create schema_version table", source))?;

    let current: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |row| row.get(0),
        )
        .map_err(|source| db_err("read schema_version", source))?;

    if let Some(latest) = MIGRATIONS.last()
        && current > latest.version
    {
        return Err(Error::UnsupportedSchema {
            found: current,
            supported: latest.version,
        });
    }

    for migration in MIGRATIONS {
        if migration.version <= current {
            continue;
        }
        let tx = conn
            .transaction()
            .map_err(|source| db_err("begin migration", source))?;
        tx.execute_batch(migration.sql)
            .map_err(|source| db_err(migration.name, source))?;
        tx.execute(
            "INSERT INTO schema_version (version, applied_at) VALUES (?1, ?2)",
            params![migration.version, now_rfc3339()],
        )
        .map_err(|source| db_err("record schema_version", source))?;
        tx.commit()
            .map_err(|source| db_err("commit migration", source))?;
    }

    Ok(())
}

const TIMESTAMP_FORMAT: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

/// Formats an instant as the fixed-width RFC 3339 UTC timestamp
/// (`YYYY-MM-DDTHH:MM:SS.sssZ`) used across jobs and audit rows.
pub(crate) fn format_timestamp(value: time::OffsetDateTime) -> String {
    value
        .format(TIMESTAMP_FORMAT)
        .expect("the fixed UTC timestamp format always formats")
}

/// Fixed-width RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SS.sssZ`) used for
/// job timestamps and audit rows; lexicographic order matches time order.
pub(crate) fn now_rfc3339() -> String {
    format_timestamp(time::OffsetDateTime::now_utc())
}

fn db_err(operation: &'static str, source: rusqlite::Error) -> Error {
    Error::Database { operation, source }
}

fn state_columns(
    state: &JobState,
    pending_reason: Option<ApprovalReason>,
) -> (&'static str, Option<String>, Option<String>) {
    match state {
        JobState::PendingApproval => (
            "pending_approval",
            None,
            pending_reason.map(|reason| reason.as_str().to_owned()),
        ),
        JobState::Queued => ("queued", None, None),
        JobState::Active => ("active", None, None),
        JobState::Completed { output_path } => ("completed", Some(output_path.clone()), None),
        JobState::Failed { reason } => ("failed", None, Some(reason.clone())),
        JobState::Rejected { reason } => ("rejected", None, Some(reason.clone())),
    }
}

/// Inserts one job row. `pending_reason` is persisted in the `reason` column
/// only while the state is `PendingApproval`.
pub(crate) fn insert_job(
    conn: &Connection,
    job: &DownloadJob,
    pending_reason: Option<ApprovalReason>,
) -> Result<()> {
    let (state, output_path, reason) = state_columns(&job.state, pending_reason);
    let all_artists = serde_json::to_string(&job.all_artists).map_err(|source| Error::Json {
        context: "jobs.all_artists",
        source,
    })?;

    conn.execute(
        "INSERT INTO jobs (
            id, video_id, track_name, artist_name, all_artists,
            use_artist_in_filename, filename, requested_by, state,
            output_path, reason, progress, created_at, updated_at, note
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            job.id,
            job.video_id,
            job.track_name,
            job.artist_name,
            all_artists,
            i64::from(job.use_artist_in_filename),
            job.filename,
            job.requested_by.as_str(),
            state,
            output_path,
            reason,
            i64::from(job.progress),
            job.created_at,
            job.updated_at,
            job.note.as_deref(),
        ],
    )
    .map_err(|source| db_err("insert job", source))?;
    Ok(())
}

/// Updates the mutable state columns of an existing job row.
pub(crate) fn update_job(
    conn: &Connection,
    job: &DownloadJob,
    pending_reason: Option<ApprovalReason>,
) -> Result<()> {
    let (state, output_path, reason) = state_columns(&job.state, pending_reason);
    let changed = conn
        .execute(
            "UPDATE jobs
             SET state = ?1, output_path = ?2, reason = ?3, progress = ?4, updated_at = ?5
             WHERE id = ?6",
            params![
                state,
                output_path,
                reason,
                i64::from(job.progress),
                job.updated_at,
                job.id,
            ],
        )
        .map_err(|source| db_err("update job", source))?;
    if changed == 0 {
        return Err(Error::JobNotFound {
            job_id: job.id.clone(),
        });
    }
    Ok(())
}

pub(crate) fn update_job_progress(
    conn: &Connection,
    job_id: &str,
    progress: u8,
    updated_at: &str,
) -> Result<()> {
    let changed = conn
        .execute(
            "UPDATE jobs SET progress = ?1, updated_at = ?2 WHERE id = ?3",
            params![i64::from(progress), updated_at, job_id],
        )
        .map_err(|source| db_err("update job progress", source))?;
    if changed == 0 {
        return Err(Error::JobNotFound {
            job_id: job_id.to_owned(),
        });
    }
    Ok(())
}

/// Inserts one audit row with JSON `detail`.
pub(crate) fn insert_audit(
    conn: &Connection,
    ts: &str,
    actor: &str,
    action: &str,
    job_id: Option<&str>,
    detail: &Value,
) -> Result<()> {
    let detail_json = serde_json::to_string(detail).map_err(|source| Error::Json {
        context: "audit.detail",
        source,
    })?;
    conn.execute(
        "INSERT INTO audit (ts, actor, action, job_id, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![ts, actor, action, job_id, detail_json],
    )
    .map_err(|source| db_err("insert audit row", source))?;
    Ok(())
}

pub(crate) fn load_job(conn: &Connection, job_id: &str) -> Result<Option<StoredJob>> {
    let raw = conn
        .query_row(
            "SELECT id, video_id, track_name, artist_name, all_artists,
                    use_artist_in_filename, filename, requested_by, state,
                    output_path, reason, progress, created_at, updated_at, note
             FROM jobs WHERE id = ?1",
            params![job_id],
            RawJobRow::from_row,
        )
        .optional()
        .map_err(|source| db_err("load job", source))?;
    raw.map(RawJobRow::into_stored).transpose()
}

pub(crate) fn load_jobs_by_video(conn: &Connection, video_id: &str) -> Result<Vec<StoredJob>> {
    let mut statement = conn
        .prepare(
            "SELECT id, video_id, track_name, artist_name, all_artists,
                    use_artist_in_filename, filename, requested_by, state,
                    output_path, reason, progress, created_at, updated_at, note
             FROM jobs WHERE video_id = ?1 ORDER BY created_at ASC, rowid ASC",
        )
        .map_err(|source| db_err("prepare jobs by video query", source))?;
    let rows = statement
        .query_map(params![video_id], RawJobRow::from_row)
        .map_err(|source| db_err("query jobs by video", source))?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|source| db_err("read jobs by video", source))?
        .into_iter()
        .map(RawJobRow::into_stored)
        .collect()
}

pub(crate) fn load_jobs(conn: &Connection, filter: &JobFilter) -> Result<Vec<StoredJob>> {
    let select = "SELECT id, video_id, track_name, artist_name, all_artists,
                         use_artist_in_filename, filename, requested_by, state,
                         output_path, reason, progress, created_at, updated_at, note
                  FROM jobs";
    let order = " ORDER BY created_at ASC, rowid ASC";

    let (sql, parameter) = match filter {
        JobFilter::All => (format!("{select}{order}"), None),
        JobFilter::Id(job_id) => (
            format!("{select} WHERE id = ?1{order}"),
            Some(job_id.clone()),
        ),
        JobFilter::State(kind) => (
            format!("{select} WHERE state = ?1{order}"),
            Some(kind.as_str().to_owned()),
        ),
        JobFilter::Initiator(initiator) => (
            format!("{select} WHERE requested_by = ?1{order}"),
            Some(initiator.as_str().to_owned()),
        ),
    };

    let mut statement = conn
        .prepare(&sql)
        .map_err(|source| db_err("prepare jobs query", source))?;
    let raw_rows = match parameter {
        Some(value) => statement
            .query_map(params![value], RawJobRow::from_row)
            .map_err(|source| db_err("query jobs", source))?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|source| db_err("read jobs", source))?,
        None => statement
            .query_map([], RawJobRow::from_row)
            .map_err(|source| db_err("query jobs", source))?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|source| db_err("read jobs", source))?,
    };
    raw_rows.into_iter().map(RawJobRow::into_stored).collect()
}

pub(crate) fn count_starts_since(conn: &Connection, since_rfc3339: &str) -> Result<u64> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit WHERE action = 'started' AND ts >= ?1",
            params![since_rfc3339],
            |row| row.get(0),
        )
        .map_err(|source| db_err("count started jobs", source))?;
    Ok(count.max(0) as u64)
}

struct RawJobRow {
    id: String,
    video_id: String,
    track_name: String,
    artist_name: String,
    all_artists: String,
    use_artist_in_filename: bool,
    filename: String,
    requested_by: String,
    state: String,
    output_path: Option<String>,
    reason: Option<String>,
    progress: i64,
    created_at: String,
    updated_at: String,
    note: Option<String>,
}

impl RawJobRow {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            video_id: row.get(1)?,
            track_name: row.get(2)?,
            artist_name: row.get(3)?,
            all_artists: row.get(4)?,
            use_artist_in_filename: row.get(5)?,
            filename: row.get(6)?,
            requested_by: row.get(7)?,
            state: row.get(8)?,
            output_path: row.get(9)?,
            reason: row.get(10)?,
            progress: row.get(11)?,
            created_at: row.get(12)?,
            updated_at: row.get(13)?,
            note: row.get(14)?,
        })
    }

    fn into_stored(self) -> Result<StoredJob> {
        let invalid = |detail: String| Error::InvalidStoredState {
            job_id: self.id.clone(),
            detail,
        };

        let all_artists: Vec<String> =
            serde_json::from_str(&self.all_artists).map_err(|source| Error::Json {
                context: "jobs.all_artists",
                source,
            })?;
        let requested_by = Initiator::from_str(&self.requested_by).map_err(&invalid)?;
        let progress = u8::try_from(self.progress)
            .ok()
            .filter(|value| *value <= 100)
            .ok_or_else(|| invalid(format!("progress {} is outside 0..=100", self.progress)))?;

        let (state, pending_reason) = match self.state.as_str() {
            "pending_approval" => {
                let pending_reason = match self.reason.as_deref() {
                    Some(reason) => Some(
                        ApprovalReason::from_str(reason)
                            .map_err(|detail| invalid(format!("reason: {detail}")))?,
                    ),
                    None => None,
                };
                (JobState::PendingApproval, pending_reason)
            }
            "queued" => (JobState::Queued, None),
            "active" => (JobState::Active, None),
            "completed" => {
                let output_path = self
                    .output_path
                    .ok_or_else(|| invalid("completed job is missing output_path".to_owned()))?;
                (JobState::Completed { output_path }, None)
            }
            "failed" => {
                let reason = self
                    .reason
                    .ok_or_else(|| invalid("failed job is missing reason".to_owned()))?;
                (JobState::Failed { reason }, None)
            }
            "rejected" => {
                let reason = self
                    .reason
                    .ok_or_else(|| invalid("rejected job is missing reason".to_owned()))?;
                (JobState::Rejected { reason }, None)
            }
            other => {
                return Err(invalid(format!("unknown state {other:?}")));
            }
        };

        Ok(StoredJob {
            job: DownloadJob {
                id: self.id,
                video_id: self.video_id,
                track_name: self.track_name,
                artist_name: self.artist_name,
                all_artists,
                use_artist_in_filename: self.use_artist_in_filename,
                filename: self.filename,
                requested_by,
                note: self.note,
                approval_reason: pending_reason,
                state,
                progress,
                created_at: self.created_at,
                updated_at: self.updated_at,
            },
            pending_reason,
        })
    }
}

/// Derives the `ProposalOutcome` returned for an existing dedupe target.
pub(crate) fn outcome_for_existing(stored: &StoredJob) -> Result<ProposalOutcome> {
    match &stored.job.state {
        JobState::Completed { output_path } => Ok(ProposalOutcome::Completed {
            job_id: stored.job.id.clone(),
            output_path: output_path.clone(),
        }),
        JobState::Queued | JobState::Active => Ok(ProposalOutcome::Queued {
            job_id: stored.job.id.clone(),
        }),
        JobState::PendingApproval => {
            let reason = stored
                .pending_reason
                .ok_or_else(|| Error::InvalidStoredState {
                    job_id: stored.job.id.clone(),
                    detail: "pending approval job is missing its approval reason".to_owned(),
                })?;
            Ok(ProposalOutcome::PendingApproval {
                job_id: stored.job.id.clone(),
                reason,
            })
        }
        other => Err(Error::InvalidStoredState {
            job_id: stored.job.id.clone(),
            detail: format!(
                "job in state {} cannot be a dedupe target",
                JobStateKind::from(other).as_str()
            ),
        }),
    }
}
