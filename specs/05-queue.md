# Spec: Download Queue, Library Store, Guardrails (`tuneport-core::queue` + `::store`)

Owner: the M3 agent. This is the safety-critical spec: every rule here is
a guardrail the reviewers verify by reading code and tests, not by
trusting the UI. Read `00-charter.md` (decision 8) and `01-architecture.md`
(paths, persistence) first.

## Model

One in-process queue owned by the app binary. Every download in the
system — from the UI, from auto-match, from MCP — is a `DownloadJob`
created by a single entry point:

```rust
pub struct ProposedItem {
    pub video_id: String,
    pub track_name: String,
    pub artist_name: String,
    pub all_artists: Vec<String>,
    pub use_artist_in_filename: bool,
    pub confidence: Option<u8>,   // present when scored by the match flow
}

pub enum ProposalOutcome {
    Queued { job_id: String },              // existing pending job for same video
    Completed { job_id: String, output_path: String },  // dedupe hit
    PendingApproval { job_id: String, reason: ApprovalReason },
}

pub enum ApprovalReason { BatchOverLimit, ConfidenceBelowFloor }

impl Queue {
    /// The only way work enters the system. Applies all gates below.
    pub fn propose(&self, items: Vec<ProposedItem>, initiator: Initiator, note: Option<String>)
        -> Vec<ProposalOutcome>;

    /// Human-only. No code path exposes these to MCP.
    pub fn approve(&self, job_id: &str) -> Result<()>;
    pub fn reject(&self, job_id: &str, reason: &str) -> Result<()>;

    pub fn list(&self, filter: JobFilter) -> Vec<DownloadJob>;
}
```

The method signatures are illustrative — reshape freely, keep the gate
semantics. The executor consumes `Queued` jobs FIFO with
`concurrent_downloads`
(default 2) parallel downloads. There is no other executor path; anything
that downloads bypassing `propose` is a spec violation.

`DownloadJob` also surfaces `note: Option<String>` (the proposal note) and
`approval_reason: Option<ApprovalReason>` (the persisted `PendingApproval`
reason) so the UI approval inbox can show initiator + note
(`07-ui.md`). `note` is stored in `jobs.note` (migration 2) and preserved
across all states; `approval_reason` is cleared when the job leaves
`PendingApproval`. Audit rows and guardrail semantics are unchanged.

## Gates (in order, all hard requirements with tests)

1. **Confinement.** Destination = `music_dir` joined with the P3 filename.
   The executor computes the path itself from `music_dir` + job fields —
   callers never supply a path. Any computed path escaping `music_dir`
   is a `Failed` job with reason `confinement` (test with `..` in
   titles — the sanitizer should make this unreachable; the executor
   re-validates anyway, defense in depth).
2. **Dedupe.** Same `video_id` with an existing `Completed` job whose
   file still exists → return that job (no new download). Same `video_id`
   already `Queued`/`Active`/`PendingApproval` → return the existing
   job. Different video mapping to an existing filename → suffix the
   filename with ` ({video_id})` before `.mp3`.
3. **Confidence floor.** An item with `confidence` set and
   `< confidence_floor` (60) → `PendingApproval` /
   `ConfidenceBelowFloor`. Auto-accepted matches always carry their
   confidence; hand-picked UI selections carry the candidate's
   confidence too — the floor is about surfacing weak matches, not about
   who picked.
4. **Batch limit.** A `propose` batch with more than `max_auto_batch`
   (5) items → *every* item of that batch lands in `PendingApproval` /
   `BatchOverLimit`, atomically. No partial auto-run of large batches.
5. **Rate cap.** The executor starts at most `hourly_download_cap` (50)
   jobs per rolling hour (starts counted, not completions). Excess jobs
   stay `Queued` and are visibly "waiting for rate window" in the UI;
   nothing is dropped or rejected.
6. **Human-only approval.** `approve`/`reject` exist only on `Queue`;
   the MCP crate cannot reach them (compile-time separation in the crate
   graph: `tuneport-mcp` sees a proposal+query facade, not the `Queue`).

## Persistence and recovery (SQLite, WAL)

Tables: `jobs` (one row per `DownloadJob`, state as text), `audit`
(`ts, actor, action, job_id?, detail` — JSON detail), plus
`schema_version`. Every state transition writes `jobs` and `audit` in
one transaction.

On startup: `Active` → `Queued` (re-download); `Completed` whose file no
longer exists → `Queued`. `PendingApproval` survives restarts. Nothing
auto-starts until the UI is up and the user is able to see it.

The audit log records, for every job: creation (with initiator + note +
confidence), each gate decision, approval/rejection (with reason),
completion (with output path + size), failure (with reason). Reviewer
queries the table directly during review.

## Progress

The executor reports real progress (0..=100) from the YouTube client's
fraction callback, throttled to whole-percent writes, into the job row
and an in-process broadcast channel the UI subscribes to. No fabricated
milestone ticks (charter: dropped).

## Acceptance (reviewer checklist)

- [ ] State machine tests: every legal transition (including
      Queued→Active→Completed, Queued→Active→Failed→re-propose,
      PendingApproval→Queued, PendingApproval→Rejected) and rejection of
      illegal ones (Completed→Queued etc.).
- [ ] Gate tests, one per gate above: batch atomicity (6-item batch → 6
      PendingApproval, zero Queued), floor per-item behavior, dedupe
      returns existing ids, rate cap keeps jobs queued, confinement
      failure on crafted escape, filename collision suffix.
- [ ] Audit completeness: a scripted propose→approve→complete scenario
      leaves a queryable row for every transition with correct actor
      (`Human` vs `Agent`).
- [ ] Startup recovery: kill-and-restart mid-`Active` (simulate by
      writing rows directly) → job re-Queued; `Completed` with deleted
      file → re-Queued; audit rows preserved.
- [ ] Executor concurrency: N parallel in-flight max, verified by
      instrumenting the fake downloader (see below).
- [ ] `#[ignore]` end-to-end with the real YouTube client: propose a
      1-item batch via `Queue` → file appears under the configured music
      dir with the P3 filename; results recorded in the PR.

Testing note: the queue is tested against a `Downloader` trait (async fn
`download_mp3`) implemented by the real YouTube client in production and
by a test double in unit tests. The double records calls; it is the one
place a fake is acceptable, because the real client's own behavior is
covered by `02-youtube.md`'s network tests. The trait must not grow
methods beyond what the executor calls.

## Out of scope

Pause/resume of in-flight downloads; bandwidth throttling; scheduled
downloads; retry policies beyond "re-propose"; deleting files (the UI
may offer a delete-file action on `Completed` jobs — that is a plain
`fs::remove_file` with an audit row, nothing fancier).

## Validation record — M3b executor (2026-12-19)

Validated on Windows in worktree `tuneport-m3b` on branch `m3-executor`
after rebasing onto `e28c9ba` (M4 matching merged).

- **Real e2e:** `cargo test -p tuneport-core --test queue_e2e -- --ignored
  --nocapture --test-threads=1` → 1 passed, 0 failed. First run auto-installed
  `./libs` (`yt-dlp.exe` 23,676,803 bytes, `ffmpeg.exe` 59,771,904 bytes) and
  finished in 10.76s; a second run reusing the binaries finished in 3.91s.
  Printed: `queue e2e: job <uuid> completed; filename="jawed - Me at the
  zoo.mp3"; bytes=786149; id3=true; bitrate_kbps=320; progress_events=[2,
  100]; audit_actions=["created", "gate_confinement", "gate_dedupe",
  "gate_confidence_floor", "gate_batch_limit", "queued", "started",
  "completed"]`. Temp DB/music/client-output dir cleaned up by `TempDir`.
- **Non-network:** `cargo fmt --all -- --check`, `cargo clippy --workspace
  --all-targets -- -D warnings`, `cargo test --workspace` (227 passed, 0
  failed, 7 ignored; plus 2 doc tests passed), and `cargo deny --workspace
  check licenses advisories` all green. Executor tests are the 15 cases in
  `tests/executor.rs` plus the `fraction_to_percent` unit test in
  `src/executor.rs`; `tests/executor.rs` uses the `Downloader` test double.

