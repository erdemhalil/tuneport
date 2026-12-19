//! Tuneport desktop entry point.
//!
//! Rune's event loop (and every UI callback) must run on the main thread, so
//! this does not use `#[tokio::main]`. A multi-thread Tokio runtime is built
//! here for background work only; its handle is entered on the main thread so
//! `AppState::start_backend` (called from `on_ready`) can spawn its task.

use anyhow::Context as _;
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    tracing::info!("Tuneport {} starting", env!("CARGO_PKG_VERSION"));

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("tuneport-worker")
        .build()
        .context("build the Tuneport Tokio runtime")?;
    let handle = runtime.handle().clone();
    let _entered = handle.enter();

    tuneport_app::build_app()
        .try_run()
        .map_err(anyhow::Error::msg)?;

    // `_entered` leaves the runtime before `runtime` is dropped (reverse order).
    Ok(())
}
