//! Background service seam (`specs/07-ui.md` state model, `specs/01-architecture.md`).
//!
//! The UI thread never performs I/O. In M6b the spawned task owns the core
//! [`tuneport_core::Queue`], executor, Spotify/YouTube clients, and the
//! [`tuneport_mcp::TuneportMcp`] server, receives [`Command`]s from UI
//! handlers, and publishes [`BackendEvent`]s back to [`crate::state::AppState`]
//! before waking the UI with the Rune waker stored by `setup`.
//!
//! M6a wires only the channels and task lifecycle so the `on_ready` path is
//! real and `poll` has something concrete to drain; no core services are
//! started until M6b.

use rune::Waker;
use tokio::runtime::Handle;
use tokio::sync::mpsc;

use crate::state::Toast;

/// Commands sent from the UI thread to the background service task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Reload jobs/config (and later Spotify library) from core state.
    Refresh,
}

/// Events published by the background task to the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendEvent {
    /// A transient, contextual message for the UI (always names its operation).
    Toast(Toast),
}

/// UI-side handles to the background task: a command sender and the receiver
/// drained by `AppState::poll`. Dropping the handle closes the command channel
/// and lets the task exit.
pub struct BackendHandle {
    commands: mpsc::UnboundedSender<Command>,
    events: mpsc::UnboundedReceiver<BackendEvent>,
}

impl BackendHandle {
    /// Spawns the background task on the current Tokio runtime.
    ///
    /// Called from `on_ready` (never from a headless snapshot run), while the
    /// main thread holds an entered runtime handle. Returns a contextual error
    /// when no runtime is active instead of panicking.
    pub fn spawn(waker: Waker) -> Result<Self, String> {
        let runtime = Handle::try_current()
            .map_err(|_| "no Tokio runtime is active on the UI thread".to_owned())?;
        let (commands_tx, mut commands_rx) = mpsc::unbounded_channel::<Command>();
        let (events_tx, events_rx) = mpsc::unbounded_channel::<BackendEvent>();

        runtime.spawn(async move {
            tracing::info!("background service task started (M6a scaffold)");
            // Held for M6b, when the task publishes events through it.
            let _events = events_tx;
            while let Some(command) = commands_rx.recv().await {
                match command {
                    Command::Refresh => {
                        tracing::debug!(
                            ?command,
                            "background command received; core services are wired in M6b"
                        );
                        waker();
                    }
                }
            }
            tracing::info!("background service task stopped");
        });

        Ok(Self {
            commands: commands_tx,
            events: events_rx,
        })
    }

    /// Queues a command for the background task. Returns `false` when the task
    /// has stopped (channel closed).
    pub fn send(&self, command: Command) -> bool {
        self.commands.send(command).is_ok()
    }

    /// Non-blocking receive of the next backend event (used by `poll`).
    pub fn try_recv_event(&mut self) -> Option<BackendEvent> {
        self.events.try_recv().ok()
    }
}
