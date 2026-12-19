//! UI state model (`specs/07-ui.md` "State model").
//!
//! One `AppState` lives on the UI thread. Views are pure functions of it;
//! handlers queue mutations; `poll` applies events published by the background
//! task. The struct holds only presentation data plus the backend channel
//! handle — no queue gates, matching, filename, or confidence logic lives in
//! this crate.

use rune::{Tx, Waker};
use rune_kit::shell::PaneState;
use tuneport_core::{Collection, Config, DownloadJob, JobState, Track};

use crate::backend::{BackendEvent, BackendHandle, Command};

/// Top-level destinations reachable from the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Library,
    Jobs,
    Settings,
}

impl Section {
    /// Title shown in the main toolbar.
    pub fn title(self) -> &'static str {
        match self {
            Self::Library => "Library",
            Self::Jobs => "Jobs",
            Self::Settings => "Settings",
        }
    }
}

/// Spotify connection state as presented by the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpotifyState {
    NotConnected,
    Connecting,
    Connected { display_name: Option<String> },
}

impl SpotifyState {
    /// Whether the UI should present the connected library surface.
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected { .. })
    }
}

/// Collections and tracks loaded from Spotify for the Library screen.
///
/// M6a only renders the not-connected empty state; M6b fills these from core
/// browse calls.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibraryState {
    pub collections: Vec<Collection>,
    pub selected_collection: Option<String>,
    pub tracks: Vec<Track>,
    pub total_tracks: u64,
}

/// Tone of a transient UI message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastTone {
    Info,
    Warning,
    Error,
}

/// Transient message rendered by the UI. Errors always carry their operation
/// context (`specs/07-ui.md` hard UX rules).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub tone: ToastTone,
    pub text: String,
}

/// The single UI-thread application state.
pub struct AppState {
    /// Selected top-level destination.
    pub section: Section,
    /// Sidebar pane width/open state owned by `rune-kit`'s `SplitView`.
    pub sidebar: PaneState,
    /// Last loaded `config.toml` values (defaults before the backend loads).
    pub config: Config,
    /// Spotify OAuth/connection state.
    pub spotify: SpotifyState,
    /// Library browse data.
    pub library: LibraryState,
    /// Jobs loaded from the queue (newest list from core on refresh).
    pub jobs: Vec<DownloadJob>,
    /// Current transient message, if any.
    pub toast: Option<Toast>,
    /// Background task channels; `None` during headless scenes/snapshots.
    pub backend: Option<BackendHandle>,
    /// Rune waker used by the background task to schedule a poll.
    pub waker: Option<Waker>,
}

impl AppState {
    /// Clean initial state: Library screen, default config, no services.
    pub fn new() -> Self {
        Self {
            section: Section::Library,
            sidebar: PaneState::new(248.0).range(208.0, 336.0),
            config: Config::default(),
            spotify: SpotifyState::NotConnected,
            library: LibraryState::default(),
            jobs: Vec::new(),
            toast: None,
            backend: None,
            waker: None,
        }
    }

    /// Jobs waiting for a human decision: the persistent approval-inbox count.
    ///
    /// This is a presentation count over core state; the approval gate itself
    /// is applied by `tuneport_core::Queue`.
    pub fn pending_approvals(&self) -> usize {
        self.jobs
            .iter()
            .filter(|job| matches!(&job.state, JobState::PendingApproval))
            .count()
    }

    /// Starts the background service task once (called from `on_ready`).
    ///
    /// Sends failures to the UI as a contextual toast instead of panicking.
    pub fn start_backend(&mut self) {
        if self.backend.is_some() {
            return;
        }
        let Some(waker) = self.waker.clone() else {
            tracing::warn!("background services not started: UI waker was never registered");
            return;
        };
        match BackendHandle::spawn(waker) {
            Ok(handle) => {
                tracing::info!("background services started");
                self.backend = Some(handle);
            }
            Err(error) => {
                let text = format!("Start background services: {error}");
                tracing::error!("{text}");
                self.toast = Some(Toast {
                    tone: ToastTone::Error,
                    text,
                });
            }
        }
    }

    /// Sends a command to the background task if it is running.
    pub fn send_command(&self, command: Command) -> bool {
        self.backend
            .as_ref()
            .is_some_and(|backend| backend.send(command))
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

/// `AppSpec::setup`: stores the Rune waker for background work without
/// performing any I/O (headless scenes/snapshots also run `setup`).
pub fn setup(state: &mut AppState, waker: Waker) {
    state.waker = Some(waker);
}

/// `AppSpec::poll`: drains backend events into state before input/view runs.
///
/// Returns `true` only when visible state changed. Does nothing when no
/// backend is running (headless snapshots).
pub fn poll(state: &mut AppState, _now: f64, _tx: &mut Tx) -> bool {
    let mut events = Vec::new();
    if let Some(backend) = state.backend.as_mut() {
        while let Some(event) = backend.try_recv_event() {
            events.push(event);
        }
    }

    let mut changed = false;
    for event in events {
        match event {
            BackendEvent::Toast(toast) => {
                state.toast = Some(toast);
                changed = true;
            }
        }
    }
    changed
}
