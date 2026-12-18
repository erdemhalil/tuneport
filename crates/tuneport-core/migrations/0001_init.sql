-- Tuneport queue store schema, migration 1 (`specs/05-queue.md`).
-- No Spotify tokens or other secrets belong in this database.

CREATE TABLE jobs (
    id TEXT PRIMARY KEY NOT NULL,
    video_id TEXT NOT NULL,
    track_name TEXT NOT NULL,
    artist_name TEXT NOT NULL,
    all_artists TEXT NOT NULL,
    use_artist_in_filename INTEGER NOT NULL CHECK (use_artist_in_filename IN (0, 1)),
    filename TEXT NOT NULL,
    requested_by TEXT NOT NULL CHECK (requested_by IN ('human', 'agent')),
    state TEXT NOT NULL CHECK (state IN (
        'pending_approval',
        'queued',
        'active',
        'completed',
        'failed',
        'rejected'
    )),
    output_path TEXT,
    reason TEXT,
    progress INTEGER NOT NULL DEFAULT 0 CHECK (progress >= 0 AND progress <= 100),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX idx_jobs_video_id ON jobs (video_id);
CREATE INDEX idx_jobs_state ON jobs (state);

CREATE TABLE audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts TEXT NOT NULL,
    actor TEXT NOT NULL CHECK (actor IN ('human', 'agent', 'system')),
    action TEXT NOT NULL,
    job_id TEXT,
    detail TEXT NOT NULL
);

CREATE INDEX idx_audit_job_id ON audit (job_id);
CREATE INDEX idx_audit_action_ts ON audit (action, ts);
