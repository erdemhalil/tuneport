//! Errors produced by the MCP layer and sanitization of core errors at the
//! agent boundary.
//!
//! Tool failures are agent-visible MCP tool errors (`isError: true`) whose
//! text includes the operation name and a human-readable reason. Core errors
//! may contain token-store paths, binary-directory paths, or other filesystem
//! locations outside `music_dir`; [`sanitize_core_error`] renders them with
//! every such path removed. Secrets (Spotify refresh/access tokens, client
//! ids, config contents) are never included in any variant here.

use std::path::Path;

use rmcp::handler::server::tool::IntoCallToolResult;
use rmcp::model::{CallToolResponse, CallToolResult, ContentBlock};
use tuneport_core::Error as CoreError;

/// Errors produced by the MCP runtime itself (as opposed to tool failures,
/// which are returned in-band as MCP tool error results).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Binding the loopback HTTP listener failed.
    #[error("failed to bind MCP server on 127.0.0.1:{port}: {source}")]
    Bind {
        port: u16,
        #[source]
        source: std::io::Error,
    },
    /// An error propagated from the core domain crate.
    #[error(transparent)]
    Core(#[from] CoreError),
}

/// Convenience result alias used throughout the MCP crate.
pub type Result<T> = std::result::Result<T, Error>;

/// In-band MCP tool error rendered as `isError: true` with a sanitized,
/// contextual text message.
#[derive(Debug)]
pub(crate) struct ToolError {
    operation: &'static str,
    message: String,
}

impl ToolError {
    /// Invalid tool input (bounds, exclusive shapes, blank required text).
    pub(crate) fn invalid_input(operation: &'static str, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self {
            operation,
            message: format!("{operation} failed: {detail}"),
        }
    }

    /// An operation whose prerequisite service is not available yet.
    pub(crate) fn unavailable(operation: &'static str, detail: impl Into<String>) -> Self {
        Self::invalid_input(operation, detail)
    }

    /// A core error rendered through the MCP boundary sanitizer.
    pub(crate) fn core(operation: &'static str, error: &CoreError, music_dir: &Path) -> Self {
        Self {
            operation,
            message: format!(
                "{operation} failed: {}",
                sanitize_core_error(error, music_dir)
            ),
        }
    }

    /// The full sanitized message (used by tests and structured logs).
    #[cfg(test)]
    pub(crate) fn message(&self) -> &str {
        &self.message
    }
}

impl IntoCallToolResult for ToolError {
    fn into_call_tool_result(self) -> std::result::Result<CallToolResponse, rmcp::ErrorData> {
        tracing::warn!(
            operation = self.operation,
            message = %self.message,
            "MCP tool returned an error"
        );
        Ok(CallToolResult::error(vec![ContentBlock::text(self.message)]).into())
    }
}

/// Renders a core error for an MCP tool result without leaking secrets or
/// filesystem paths outside `music_dir`.
///
/// Token-store errors never mention the token path or file contents; binary
/// setup errors never mention the binaries directory; `Io` and confinement
/// errors only show a path when it is inside the configured music directory.
/// Raw response bodies and YouTube media URLs are never rendered (core
/// already drops response bodies and redacts URLs; this adds the path
/// guarantees for the agent boundary).
pub(crate) fn sanitize_core_error(error: &CoreError, music_dir: &Path) -> String {
    match error {
        CoreError::Io { path, source } => {
            if path_is_within(path, music_dir) {
                format!("I/O error at {}: {source}", path.display())
            } else {
                format!("I/O error (path hidden): {source}")
            }
        }
        CoreError::Random(detail) => format!("failed to obtain secure randomness: {detail}"),
        CoreError::InvalidRedirectUri { reason, .. } => {
            format!("invalid loopback redirect URI: {reason}")
        }
        CoreError::Bind { port, .. } => {
            format!("failed to bind loopback callback listener on port {port}")
        }
        CoreError::CallbackIo(_) => "Spotify login callback listener failed".to_owned(),
        CoreError::MalformedCallback(_) => "malformed Spotify login callback".to_owned(),
        CoreError::StateMismatch => "Spotify login state mismatch".to_owned(),
        CoreError::AuthorizationFailed { error, description } => match description {
            Some(description) => format!("Spotify authorization failed: {error} ({description})"),
            None => format!("Spotify authorization failed: {error}"),
        },
        CoreError::MissingCode => "Spotify callback is missing the authorization code".to_owned(),
        CoreError::Http { endpoint, source } => {
            format!("HTTP request to {endpoint} failed: {source}")
        }
        CoreError::TokenEndpoint {
            endpoint,
            status,
            oauth_error,
        } => token_failure(
            "Spotify token endpoint",
            endpoint,
            *status,
            oauth_error.as_deref(),
        ),
        CoreError::TokenDecode { endpoint, .. } => format!(
            "failed to decode Spotify token response from {endpoint}; reconnect Spotify in the Tuneport app"
        ),
        CoreError::BrowserOpen(_) => "failed to open the system browser".to_owned(),
        CoreError::ConfigDirUnavailable => {
            "could not resolve the system config directory".to_owned()
        }
        CoreError::ConfigFile { operation, .. } => {
            format!("app config file operation `{operation}` failed")
        }
        CoreError::ConfigMalformed { .. } => "app config file is malformed".to_owned(),
        CoreError::ConfigInvalid { field, .. } => {
            format!("invalid app config value for `{field}`")
        }
        CoreError::ConfigEncode { .. } => "failed to encode app config file".to_owned(),
        CoreError::InvalidQueueConfig { field, .. } => {
            format!("invalid configuration value for `{field}`")
        }
        CoreError::TokenStore { operation, .. } => format!(
            "Spotify token store operation `{operation}` failed; reconnect Spotify in the Tuneport app"
        ),
        CoreError::TokenStoreEncode { .. } => {
            "failed to encode the Spotify token file; reconnect Spotify in the Tuneport app"
                .to_owned()
        }
        CoreError::TokenStoreMalformed { .. } => {
            "saved Spotify token file is malformed; reconnect Spotify in the Tuneport app"
                .to_owned()
        }
        CoreError::TokenStoreInvalid { reason, .. } => format!(
            "saved Spotify token file is invalid ({reason}); reconnect Spotify in the Tuneport app"
        ),
        CoreError::MissingRefreshToken { endpoint } => format!(
            "Spotify token endpoint {endpoint} did not return a refresh token; reconnect Spotify in the Tuneport app"
        ),
        CoreError::RefreshFailed {
            endpoint,
            status,
            oauth_error,
        } => token_failure(
            "Spotify token refresh",
            endpoint,
            *status,
            oauth_error.as_deref(),
        ),
        CoreError::ReconnectRequired { reason } => reason.clone(),
        CoreError::ApiStatus { endpoint, status } => {
            format!("Spotify API request to {endpoint} failed with HTTP {status}")
        }
        CoreError::ApiDecode { endpoint, .. } => {
            format!("failed to decode Spotify API response from {endpoint}")
        }
        CoreError::ApiShape { endpoint, reason } => {
            format!("Spotify API response from {endpoint} had an unexpected shape: {reason}")
        }
        CoreError::InvalidLimit {
            operation,
            limit,
            max,
        } => format!("invalid limit {limit} for Spotify {operation}; expected 1..={max}"),
        CoreError::InvalidPlaylistId { id } => format!(
            "invalid Spotify playlist id {id:?}: expected non-empty ASCII letters or digits"
        ),
        CoreError::RateLimited {
            endpoint,
            retry_after_secs,
        } => match retry_after_secs {
            Some(secs) => {
                format!("Spotify API request to {endpoint} was rate limited (retry after {secs}s)")
            }
            None => format!("Spotify API request to {endpoint} was rate limited"),
        },
        CoreError::InvalidVideoRef { reference, reason } => {
            format!("invalid video reference {reference:?}: {reason}")
        }
        CoreError::YoutubeSetup { .. } => {
            "YouTube setup failed (could not prepare the yt-dlp/ffmpeg binaries)".to_owned()
        }
        CoreError::YoutubeSearch { query, .. } => {
            format!("YouTube search failed for query {query:?}")
        }
        CoreError::YoutubeResolve { video_ref, .. } => {
            format!("YouTube resolve failed for {video_ref}")
        }
        CoreError::YoutubeDownload { video_id, .. } => {
            format!("YouTube download failed for video {video_id}")
        }
        CoreError::YoutubeUpdate { .. } => "YouTube binary update failed".to_owned(),
        CoreError::Database { operation, .. } => {
            format!("queue database operation `{operation}` failed")
        }
        CoreError::StoreLockPoisoned => "the queue store lock is poisoned".to_owned(),
        CoreError::WalModeNotEnabled { mode, .. } => {
            format!("queue database did not enable WAL mode (got {mode:?})")
        }
        CoreError::UnsupportedSchema { found, supported } => format!(
            "queue database schema version {found} is newer than supported version {supported}"
        ),
        CoreError::Json { context, .. } => format!("failed to process JSON for {context}"),
        CoreError::JobNotFound { job_id } => format!("download job {job_id} not found"),
        CoreError::InvalidTransition { job_id, from, to } => {
            format!("illegal job state transition for job {job_id}: {from} -> {to}")
        }
        CoreError::InvalidStoredState { job_id, detail } => {
            format!("stored job {job_id} has invalid data: {detail}")
        }
        CoreError::ProgressOnInactiveJob { job_id, state } => {
            format!("cannot update progress for job {job_id}: job is {state}, not active")
        }
        CoreError::InvalidProgress { job_id, progress } => {
            format!("invalid progress {progress} for job {job_id}; expected 0..=100")
        }
        CoreError::Confinement { filename, .. } => {
            format!("destination filename {filename:?} escapes the configured music directory")
        }
        CoreError::ExecutorAlreadyRunning => "the download executor is already running".to_owned(),
        CoreError::ExecutorNoRuntime => {
            "the download executor requires an active Tokio runtime to start".to_owned()
        }
    }
}

fn token_failure(prefix: &str, endpoint: &str, status: u16, oauth_error: Option<&str>) -> String {
    match oauth_error {
        Some(code) => {
            format!(
                "{prefix} {endpoint} returned HTTP {status} ({code}); reconnect Spotify in the Tuneport app"
            )
        }
        None => {
            format!(
                "{prefix} {endpoint} returned HTTP {status}; reconnect Spotify in the Tuneport app"
            )
        }
    }
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    !root.as_os_str().is_empty() && path.starts_with(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn core_errors_propagate_transparently() {
        let core = tuneport_core::Error::Io {
            path: "config.toml".into(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "missing"),
        };

        let err = Error::from(core);

        assert_eq!(err.to_string(), "I/O error at config.toml: missing");
    }

    #[test]
    fn token_store_errors_never_expose_paths_or_secrets() {
        let secret_dir = PathBuf::from(r"C:\Users\secret-user\AppData\Roaming\tuneport");
        let token_path = secret_dir.join("spotify_token.json");
        let parse_error = serde_json::from_str::<serde_json::Value>("{bad").unwrap_err();
        let encode_error = serde_json::from_str::<serde_json::Value>("{bad").unwrap_err();

        let errors = [
            CoreError::TokenStore {
                path: token_path.clone(),
                operation: "replace token file",
                source: std::io::Error::other("access denied"),
            },
            CoreError::TokenStoreEncode {
                path: token_path.clone(),
                source: encode_error,
            },
            CoreError::TokenStoreMalformed {
                path: token_path.clone(),
                source: parse_error,
            },
            CoreError::TokenStoreInvalid {
                path: token_path.clone(),
                reason: "refresh token is empty".to_owned(),
            },
        ];

        for error in &errors {
            let rendered =
                sanitize_core_error(error, Path::new(r"C:\Users\secret-user\Music\Tuneport"));
            assert!(rendered.to_lowercase().contains("spotify"), "{rendered}");
            assert!(!rendered.contains("secret-user"), "path leaked: {rendered}");
            assert!(
                !rendered.contains("spotify_token.json"),
                "path leaked: {rendered}"
            );
            assert!(!rendered.contains("AppData"), "path leaked: {rendered}");
        }
    }

    #[test]
    fn io_and_confinement_errors_hide_paths_outside_music_dir() {
        let music_dir = PathBuf::from(r"C:\Users\local\Music\Tuneport");
        let outside = PathBuf::from(r"C:\Users\local\AppData\Roaming\tuneport\tuneport.db");

        let io_outside = CoreError::Io {
            path: outside.clone(),
            source: std::io::Error::other("denied"),
        };
        let rendered = sanitize_core_error(&io_outside, &music_dir);
        assert!(!rendered.contains("AppData"), "path leaked: {rendered}");
        assert!(!rendered.contains("tuneport.db"), "path leaked: {rendered}");
        assert!(rendered.contains("denied"), "{rendered}");

        let io_inside = CoreError::Io {
            path: music_dir.join("Song.mp3"),
            source: std::io::Error::other("disk full"),
        };
        let rendered = sanitize_core_error(&io_inside, &music_dir);
        assert!(rendered.contains("Song.mp3"), "{rendered}");

        let confinement = CoreError::Confinement {
            root: music_dir.clone(),
            filename: "../escape.mp3".to_owned(),
        };
        let rendered = sanitize_core_error(&confinement, &music_dir);
        assert!(
            rendered.contains("escapes the configured music directory"),
            "{rendered}"
        );

        let wal = CoreError::WalModeNotEnabled {
            path: outside,
            mode: "delete".to_owned(),
        };
        let rendered = sanitize_core_error(&wal, &music_dir);
        assert!(!rendered.contains("AppData"), "path leaked: {rendered}");
        assert!(!rendered.contains("tuneport.db"), "path leaked: {rendered}");
    }

    #[test]
    fn tool_error_carries_operation_context_and_marks_tool_error() {
        let error = ToolError::core(
            "list_tracks",
            &CoreError::InvalidLimit {
                operation: "liked tracks",
                limit: 51,
                max: 50,
            },
            Path::new("music"),
        );
        assert!(error.message().starts_with("list_tracks failed:"));
        assert!(error.message().contains("invalid limit 51"));
        assert!(error.message().contains("1..=50"));
    }
}
