//! Tuneport desktop UI: Rune app shell, fixed theme, screens, scenes, and the
//! background service seam (`specs/07-ui.md`).
//!
//! The UI thread owns one [`AppState`] mutated only through Rune handlers and
//! `poll`; views are pure functions of that state. Core domain logic (queue
//! gates, matching, filenames, Spotify/YouTube clients) belongs to
//! `tuneport-core` and runs inside the background task started from
//! `on_ready` (`backend.rs`), never in the views.

#![forbid(unsafe_code)]

pub mod art;
pub mod backend;
pub mod scenes;
pub mod state;
pub mod theme;
pub mod view;

use rune::{App, AppSpec};

use crate::backend::BackendPaths;
use crate::state::AppState;

/// Window title and default/minimum window size (`specs/07-ui.md`).
pub const WINDOW_TITLE: &str = "Tuneport";
pub const WINDOW_SIZE: (f32, f32) = (1280.0, 800.0);
pub const WINDOW_MIN_SIZE: (f32, f32) = (1024.0, 680.0);

/// Builds the Rune app with production backend paths.
///
/// `on_ready` does not run for headless `--snap`/`--scene` runs or for
/// `App::headless_runtime`, so scenes and snapshots are deterministic and never
/// start background work.
pub fn build_app() -> App<AppState> {
    build_app_inner(None)
}

/// Builds the Rune app with explicit backend paths (scripted headless
/// end-to-end tests use a temporary config/database/music root).
pub fn build_app_with_paths(paths: BackendPaths) -> App<AppState> {
    build_app_inner(Some(paths))
}

fn build_app_inner(paths: Option<BackendPaths>) -> App<AppState> {
    let mut spec = AppSpec::new(WINDOW_TITLE, WINDOW_SIZE, AppState::new, view::view);
    spec.min_size = Some(WINDOW_MIN_SIZE);
    spec.scenes = scenes::SCENES;
    spec.setup = Some(state::setup);
    spec.poll = Some(state::poll);

    let app = match paths {
        Some(paths) => spec.with_init(move || AppState::new().with_backend_paths(paths.clone())),
        None => App::new(spec),
    };
    let app = app.strict_keys(true);
    let handle = app.handle();
    app.on_ready(move |_| {
        handle.update(|state, _| state.start_backend());
    })
}
