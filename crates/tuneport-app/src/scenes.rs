//! Headless scene registry (`specs/07-ui.md` verification).
//!
//! Every scene seeds [`AppState`] synchronously from real core state and must
//! work without a window, without a Tokio runtime, and without starting the
//! backend. Existing snapshots are reviewed like code, so scene names are
//! stable: `--scene <name> --snap <file.png>`.
//!
//! M6a ships the `shell` smoke scene. M6b adds the full set: library
//! disconnected/empty, library connected with collections, collection tracks,
//! match panel with mixed-confidence candidates, jobs per state including an
//! agent-initiated approval with note and a rate-limited queued job, settings.

use std::path::PathBuf;

use tempfile::TempDir;
use tuneport_core::{
    Config, DownloadJob, Initiator, JobFilter, JobStateKind, ProposedItem, Queue, QueueConfig,
    Store,
};

use crate::state::{AppState, LibraryState, Section, SpotifyState};

/// The approval note seeded by the shell scene.
pub const SHELL_APPROVAL_NOTE: &str =
    "Mira Vale — Low Tide EP. Matched all six tracks; please review the batch.";

/// A named scene callback that seeds [`AppState`] synchronously.
pub type Scene = fn(&mut AppState);

/// `(name, apply)` pairs rendered by `--scene NAME` and listed by
/// `--list-scenes`.
pub const SCENES: &[(&str, Scene)] = &[("shell", shell)];

/// Shell smoke scene: the real app frame on first run — Spotify not connected,
/// an empty library, and six agent-proposed downloads waiting in the approval
/// inbox (seeded through `Queue::propose`, so the batch gate decides their
/// state rather than the scene).
fn shell(state: &mut AppState) {
    *state = AppState::new();
    state.config = Config::default();
    state.section = Section::Library;
    state.spotify = SpotifyState::NotConnected;
    state.library = LibraryState::default();
    state.jobs = seed_agent_approval_batch();
}

const SHELL_TRACKS: [(&str, &str, &str); 6] = [
    ("Low Tide", "Mira Vale", "Mv9xQ2pT1aA"),
    ("Paper Lanterns", "Mira Vale", "Fh4kL0sW7bE"),
    ("The Long Way Home", "Mira Vale", "Tq8mN3rY2cU"),
    ("Salt Air", "Mira Vale", "Jx5pD1vK9oL"),
    ("Slow Signal", "Mira Vale", "Zb2wG6hC3rS"),
    ("Last Ferry", "Mira Vale", "Ky7nB4eT8mV"),
];

/// Opens a throwaway SQLite store in a temp dir, lets `Queue::propose` apply
/// its gates to six agent-proposed items (above the default 5-item auto
/// batch), and returns the resulting pending-approval jobs in creation order.
fn seed_agent_approval_batch() -> Vec<DownloadJob> {
    let Ok(dir) = tempfile::tempdir() else {
        tracing::error!("scene seed: could not create temp dir");
        return Vec::new();
    };

    match propose_in_temp_queue(&dir) {
        Ok(jobs) => jobs,
        Err(error) => {
            tracing::error!(%error, "scene seed: could not seed the approval inbox");
            Vec::new()
        }
    }
}

fn propose_in_temp_queue(dir: &TempDir) -> Result<Vec<DownloadJob>, String> {
    let db_path: PathBuf = dir.path().join("scene.db");
    let store = Store::open(&db_path).map_err(|error| error.to_string())?;
    let config = QueueConfig::with_music_dir(dir.path().join("music"));
    let queue = Queue::open(store, config).map_err(|error| error.to_string())?;

    let items: Vec<ProposedItem> = SHELL_TRACKS
        .iter()
        .map(|(title, artist, video_id)| ProposedItem {
            video_id: (*video_id).to_owned(),
            track_name: (*title).to_owned(),
            artist_name: (*artist).to_owned(),
            all_artists: vec![(*artist).to_owned()],
            use_artist_in_filename: true,
            // Above the default confidence floor (60): only the batch gate fires.
            confidence: Some(88),
        })
        .collect();

    let outcomes = queue
        .propose(
            items,
            Initiator::Agent,
            Some(SHELL_APPROVAL_NOTE.to_owned()),
        )
        .map_err(|error| error.to_string())?;
    if outcomes.len() != SHELL_TRACKS.len() {
        return Err(format!(
            "expected one proposal outcome per seeded track, got {}",
            outcomes.len()
        ));
    }

    queue
        .list(JobFilter::State(JobStateKind::PendingApproval))
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuneport_core::{ApprovalReason, JobState};

    #[test]
    fn scenes_have_unique_names_and_include_shell() {
        let mut names = Vec::new();
        for &(name, apply) in SCENES {
            assert!(!names.contains(&name), "duplicate scene name {name}");
            names.push(name);
            let mut state = AppState::new();
            apply(&mut state);
            assert!(
                state.backend.is_none(),
                "scene {name} must not start the backend"
            );
        }
        assert!(names.contains(&"shell"));
    }

    #[test]
    fn shell_scene_seeds_real_agent_approval_batch() {
        let mut state = AppState::new();
        shell(&mut state);

        assert_eq!(state.section, Section::Library);
        assert_eq!(state.spotify, SpotifyState::NotConnected);
        assert!(state.library.collections.is_empty());
        assert_eq!(state.pending_approvals(), 6);
        assert_eq!(state.jobs.len(), 6);

        for (job, (title, artist, video_id)) in state.jobs.iter().zip(SHELL_TRACKS) {
            assert_eq!(job.track_name, title);
            assert_eq!(job.artist_name, artist);
            assert_eq!(job.video_id, video_id);
            assert_eq!(job.requested_by, Initiator::Agent);
            assert_eq!(job.note.as_deref(), Some(SHELL_APPROVAL_NOTE));
            assert_eq!(job.approval_reason, Some(ApprovalReason::BatchOverLimit));
            assert!(matches!(&job.state, JobState::PendingApproval));
            assert_eq!(job.progress, 0);
            assert!(job.filename.ends_with(".mp3"));
        }
    }

    #[test]
    fn pending_approval_count_ignores_non_pending_jobs() {
        let mut state = AppState::new();
        shell(&mut state);
        if let Some(job) = state.jobs.first_mut() {
            job.state = JobState::Queued;
        }
        assert_eq!(state.pending_approvals(), 5);
    }
}
