use std::path::PathBuf;

use thiserror::Error;

/// Errors produced by core domain operations.
#[derive(Debug, Error)]
pub enum Error {
    /// A filesystem operation failed.
    #[error("I/O error at {path}: {source}")]
    Io {
        /// The path the operation was working on.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    #[error("failed to obtain secure randomness: {0}")]
    Random(String),

    #[error("invalid loopback redirect URI `{uri}`: {reason}")]
    InvalidRedirectUri { uri: String, reason: String },

    #[error("failed to bind loopback callback listener on 127.0.0.1:{port}: {source}")]
    Bind {
        port: u16,
        #[source]
        source: std::io::Error,
    },

    #[error("loopback callback listener I/O failed: {0}")]
    CallbackIo(#[from] std::io::Error),

    #[error("malformed callback request: {0}")]
    MalformedCallback(String),

    #[error("OAuth state mismatch on callback")]
    StateMismatch,

    #[error(
        "Spotify authorization failed: {error}{}",
        .description
            .as_deref()
            .map(|description| format!(" ({description})"))
            .unwrap_or_default()
    )]
    AuthorizationFailed {
        error: String,
        description: Option<String>,
    },

    #[error("callback is missing the authorization code")]
    MissingCode,

    #[error("HTTP request to {endpoint} failed: {source}")]
    Http {
        endpoint: String,
        #[source]
        source: reqwest::Error,
    },

    /// The token endpoint rejected a token request. Only an allowlisted
    /// OAuth error code is retained; the raw response body is dropped so it
    /// can never leak through `Display` or `Debug`.
    #[error(
        "token endpoint {endpoint} returned HTTP {status}{}",
        .oauth_error
            .as_deref()
            .map(|code| format!(" ({code})"))
            .unwrap_or_default()
    )]
    TokenEndpoint {
        endpoint: String,
        status: u16,
        oauth_error: Option<String>,
    },

    #[error("failed to decode token response from {endpoint}: {source}")]
    TokenDecode {
        endpoint: String,
        #[source]
        source: serde_json::Error,
    },

    #[error("failed to open the system browser: {0}")]
    BrowserOpen(#[source] std::io::Error),

    #[error("could not resolve the system config directory")]
    ConfigDirUnavailable,

    #[error("Spotify token store operation `{operation}` failed for {path}: {source}")]
    TokenStore {
        path: PathBuf,
        operation: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to encode Spotify token file at {path}: {source}")]
    TokenStoreEncode {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error(
        "saved Spotify token file at {path} is malformed; reconnect Spotify to sign in: {source}"
    )]
    TokenStoreMalformed {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error(
        "saved Spotify token file at {path} is invalid; reconnect Spotify to sign in: {reason}"
    )]
    TokenStoreInvalid { path: PathBuf, reason: String },

    #[error("Spotify token endpoint {endpoint} did not return a refresh token")]
    MissingRefreshToken { endpoint: String },

    #[error(
        "Spotify token refresh at {endpoint} failed with HTTP {status}{}",
        .oauth_error
            .as_deref()
            .map(|code| format!(" ({code})"))
            .unwrap_or_default()
    )]
    RefreshFailed {
        endpoint: String,
        status: u16,
        oauth_error: Option<String>,
    },

    #[error("Spotify reconnection required: {reason}")]
    ReconnectRequired { reason: String },

    #[error("Spotify API request to {endpoint} failed with HTTP {status}")]
    ApiStatus { endpoint: String, status: u16 },

    #[error("failed to decode Spotify API response from {endpoint}: {source}")]
    ApiDecode {
        endpoint: String,
        #[source]
        source: serde_json::Error,
    },

    #[error("Spotify API response from {endpoint} had an unexpected shape: {reason}")]
    ApiShape {
        endpoint: String,
        reason: &'static str,
    },

    #[error("invalid limit {limit} for Spotify {operation}; expected 1..={max}")]
    InvalidLimit {
        operation: &'static str,
        limit: u32,
        max: u32,
    },

    #[error("invalid Spotify playlist id {id:?}: expected non-empty ASCII letters or digits")]
    InvalidPlaylistId { id: String },

    #[error(
        "Spotify API request to {endpoint} was rate limited{}",
        .retry_after_secs
            .map(|secs| format!(" (retry after {secs}s)"))
            .unwrap_or_default()
    )]
    RateLimited {
        endpoint: String,
        retry_after_secs: Option<u64>,
    },

    /// A video reference passed to `Youtube::resolve` was neither a bare
    /// 11-character YouTube video id nor an absolute http(s) URL.
    #[error("invalid video reference {reference:?}: {reason}")]
    InvalidVideoRef {
        /// The rejected reference, as supplied by the caller.
        reference: String,
        /// Why the reference was rejected.
        reason: &'static str,
    },

    /// Setting up the YouTube client (auto-installing or building with the
    /// configured binaries) failed.
    #[error(
        "YouTube setup failed for binaries directory {}: {}",
        .binaries_dir.display(),
        redact_source(source)
    )]
    YoutubeSetup {
        /// The directory that should hold the `yt-dlp` and `ffmpeg` binaries.
        binaries_dir: PathBuf,
        /// The original error from the `yt-dlp` crate; its message is
        /// rendered with absolute URLs redacted. Boxed to keep [`Error`] small.
        #[source]
        source: Box<yt_dlp::error::Error>,
    },

    /// A YouTube search through the `yt-dlp` crate failed.
    #[error("YouTube search failed for query {query:?}: {}", redact_source(source))]
    YoutubeSearch {
        /// The search query that was sent.
        query: String,
        /// The original error from the `yt-dlp` crate; its message is
        /// rendered with absolute URLs redacted. Boxed to keep [`Error`] small.
        #[source]
        source: Box<yt_dlp::error::Error>,
    },

    /// Resolving a YouTube video reference through the `yt-dlp` crate failed.
    #[error("YouTube resolve failed for {video_ref}: {}", redact_source(source))]
    YoutubeResolve {
        /// The canonicalized video reference (watch URL) that was resolved.
        video_ref: String,
        /// The original error from the `yt-dlp` crate; its message is
        /// rendered with absolute URLs redacted. Boxed to keep [`Error`] small.
        #[source]
        source: Box<yt_dlp::error::Error>,
    },

    /// Downloading a YouTube video's audio as MP3 through the `yt-dlp` crate
    /// failed.
    #[error(
        "YouTube MP3 download failed for video {video_id}: {}",
        redact_source(source)
    )]
    YoutubeDownload {
        /// The video id being downloaded.
        video_id: String,
        /// The original error from the `yt-dlp` crate; its message is
        /// rendered with absolute URLs redacted. Boxed to keep [`Error`] small.
        #[source]
        source: Box<yt_dlp::error::Error>,
    },

    /// A config file read, write, or atomic-replace operation failed.
    #[error("config file operation `{operation}` failed for {path}: {source}")]
    ConfigFile {
        /// The config (or temporary) file the operation was working on.
        path: PathBuf,
        /// Which filesystem step failed.
        operation: &'static str,
        #[source]
        source: std::io::Error,
    },

    /// A config file contained malformed TOML or wrong value types.
    #[error("config file at {path} is malformed: {source}")]
    ConfigMalformed {
        path: PathBuf,
        #[source]
        source: Box<toml::de::Error>,
    },

    /// A config file carried values outside the valid ranges.
    #[error("invalid config value for `{field}` at {path}: {detail}")]
    ConfigInvalid {
        path: PathBuf,
        field: &'static str,
        detail: String,
    },

    /// A config file could not be encoded as TOML.
    #[error("failed to encode config file at {path}: {source}")]
    ConfigEncode {
        path: PathBuf,
        #[source]
        source: Box<toml::ser::Error>,
    },

    /// A queue/configuration value was rejected before being applied or saved.
    #[error("invalid configuration value for `{field}`: {detail}")]
    InvalidQueueConfig { field: &'static str, detail: String },

    /// Updating the managed YouTube binary through the `yt-dlp` crate failed.
    #[error(
        "YouTube binary update failed for binaries directory {}: {}",
        .binaries_dir.display(),
        redact_source(source)
    )]
    YoutubeUpdate {
        /// The directory holding the managed `yt-dlp` and `ffmpeg` binaries.
        binaries_dir: PathBuf,
        /// The original error from the `yt-dlp` crate; its message is
        /// rendered with absolute URLs redacted. Boxed to keep [`Error`] small.
        #[source]
        source: Box<yt_dlp::error::Error>,
    },

    /// A SQLite operation failed.
    #[error("SQLite operation `{operation}` failed: {source}")]
    Database {
        operation: &'static str,
        #[source]
        source: rusqlite::Error,
    },

    /// The in-process store mutex was poisoned by a panicking thread.
    #[error("the queue store lock is poisoned")]
    StoreLockPoisoned,

    /// SQLite did not switch the database file into WAL mode.
    #[error("SQLite database at {path} did not enable WAL mode (got {mode:?})")]
    WalModeNotEnabled { path: PathBuf, mode: String },

    /// The database schema is newer than this binary supports.
    #[error("database schema version {found} is newer than supported version {supported}")]
    UnsupportedSchema { found: i64, supported: i64 },

    /// Failed to encode or decode JSON persisted in the store or audit log.
    #[error("failed to process JSON for {context}: {source}")]
    Json {
        context: &'static str,
        #[source]
        source: serde_json::Error,
    },

    /// A job id was not found in the store.
    #[error("download job {job_id} not found")]
    JobNotFound { job_id: String },

    /// A requested state transition is illegal in the queue state machine.
    #[error("illegal job state transition for job {job_id}: {from} -> {to}")]
    InvalidTransition {
        job_id: String,
        from: &'static str,
        to: &'static str,
    },

    /// A persisted job row could not be decoded into a valid state.
    #[error("stored job {job_id} has invalid data: {detail}")]
    InvalidStoredState { job_id: String, detail: String },

    /// A progress update targeted a job that is not `Active`.
    #[error("cannot update progress for job {job_id}: job is {state}, not active")]
    ProgressOnInactiveJob { job_id: String, state: &'static str },

    /// A progress percentage was outside `0..=100`.
    #[error("invalid progress {progress} for job {job_id}; expected 0..=100")]
    InvalidProgress { job_id: String, progress: u8 },

    /// A computed destination escaped the configured music directory.
    #[error("destination filename {filename:?} escapes music directory {}", root.display())]
    Confinement { root: PathBuf, filename: String },

    /// The executor is already running in a background loop or driver call.
    #[error("the download executor is already running")]
    ExecutorAlreadyRunning,

    /// [`crate::Executor::start`] was called without an active Tokio runtime.
    #[error("the download executor requires an active Tokio runtime to start")]
    ExecutorNoRuntime,
}

impl Error {
    pub(crate) fn youtube_setup(binaries_dir: PathBuf, source: yt_dlp::error::Error) -> Self {
        Self::YoutubeSetup {
            binaries_dir,
            source: Box::new(source),
        }
    }

    pub(crate) fn youtube_search(query: &str, source: yt_dlp::error::Error) -> Self {
        Self::YoutubeSearch {
            query: query.to_owned(),
            source: Box::new(source),
        }
    }

    pub(crate) fn youtube_resolve(video_ref: &str, source: yt_dlp::error::Error) -> Self {
        Self::YoutubeResolve {
            video_ref: video_ref.to_owned(),
            source: Box::new(source),
        }
    }

    pub(crate) fn youtube_download(video_id: &str, source: yt_dlp::error::Error) -> Self {
        Self::YoutubeDownload {
            video_id: video_id.to_owned(),
            source: Box::new(source),
        }
    }

    pub(crate) fn youtube_update(binaries_dir: PathBuf, source: yt_dlp::error::Error) -> Self {
        Self::YoutubeUpdate {
            binaries_dir,
            source: Box::new(source),
        }
    }
}

pub(crate) fn redact_source(source: &yt_dlp::error::Error) -> String {
    redact_urls(&source.to_string())
}

/// Replaces absolute URLs (`http://` or `https://`) in a message with
/// `[redacted-url]`.
///
/// Signed media URLs (and their tokens) must never end up in error strings,
/// logs, job failure reasons, or audit rows; the original error stays
/// available through [`std::error::Error::source`].
pub(crate) fn redact_urls(message: &str) -> String {
    let mut output = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(start) = find_url_start(rest) {
        output.push_str(&rest[..start]);
        output.push_str("[redacted-url]");
        let tail = &rest[start..];
        let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
        rest = &tail[end..];
    }
    output.push_str(rest);
    output
}

/// Byte offset of the earliest case-insensitive `http://` or `https://` in
/// `message`, if any. Matching ASCII bytes keeps every returned offset on a
/// UTF-8 character boundary.
fn find_url_start(message: &str) -> Option<usize> {
    const SCHEMES: [&[u8]; 2] = [b"http://", b"https://"];
    let bytes = message.as_bytes();
    SCHEMES
        .iter()
        .filter_map(|scheme| {
            bytes
                .windows(scheme.len())
                .position(|window| window.eq_ignore_ascii_case(scheme))
        })
        .min()
}

/// Convenience result alias used throughout the core crate.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_error_display_includes_path_and_source() {
        let err = Error::Io {
            path: PathBuf::from("config.toml"),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "missing"),
        };

        assert_eq!(err.to_string(), "I/O error at config.toml: missing");
        assert!(std::error::Error::source(&err).is_some());
    }

    #[test]
    fn invalid_video_ref_display_includes_reference_and_reason() {
        let err = Error::InvalidVideoRef {
            reference: "not a video".to_owned(),
            reason: "expected an absolute http(s) URL or an 11-character video id",
        };

        assert_eq!(
            err.to_string(),
            "invalid video reference \"not a video\": expected an absolute http(s) URL or an 11-character video id"
        );
        assert!(std::error::Error::source(&err).is_none());
    }

    #[test]
    fn youtube_error_display_redacts_urls_and_preserves_source() {
        let source = yt_dlp::error::Error::VideoFetch {
            url: "https://media.example/videoplayback?sig=topsecret".to_owned(),
            reason: "boom".to_owned(),
        };
        let err = Error::youtube_download("jNQXAC9IVRw", source);

        let rendered = err.to_string();
        assert!(rendered.contains("MP3 download"));
        assert!(rendered.contains("jNQXAC9IVRw"));
        assert!(rendered.contains("[redacted-url]"));
        assert!(rendered.contains("boom"));
        assert!(!rendered.contains("topsecret"));
        assert!(!rendered.contains("media.example"));

        let source = std::error::Error::source(&err).expect("crate error must be preserved");
        let source = source
            .downcast_ref::<Box<yt_dlp::error::Error>>()
            .expect("source must be the original yt-dlp error");
        match source.as_ref() {
            yt_dlp::error::Error::VideoFetch { url, reason } => {
                assert_eq!(url, "https://media.example/videoplayback?sig=topsecret");
                assert_eq!(reason, "boom");
            }
            other => panic!("unexpected source variant: {other}"),
        }
    }

    #[test]
    fn youtube_error_variants_include_operation_and_target_context() {
        let crate_error = || yt_dlp::error::Error::VideoFetch {
            url: "https://media.example/videoplayback?sig=topsecret".to_owned(),
            reason: "boom".to_owned(),
        };

        let setup = Error::youtube_setup(PathBuf::from("libs"), crate_error()).to_string();
        assert!(setup.contains("setup"));
        assert!(setup.contains("libs"));
        assert!(!setup.contains("topsecret"));

        let search = Error::youtube_search("Me at the zoo", crate_error()).to_string();
        assert!(search.contains("search"));
        assert!(search.contains("Me at the zoo"));
        assert!(!search.contains("topsecret"));

        let resolve =
            Error::youtube_resolve("https://www.youtube.com/watch?v=jNQXAC9IVRw", crate_error())
                .to_string();
        assert!(resolve.contains("resolve"));
        assert!(resolve.contains("jNQXAC9IVRw"));
        assert!(!resolve.contains("topsecret"));

        let update = Error::youtube_update(PathBuf::from("libs"), crate_error());
        let update_message = update.to_string();
        assert!(update_message.contains("update"));
        assert!(update_message.contains("libs"));
        assert!(update_message.contains("[redacted-url]"));
        assert!(!update_message.contains("topsecret"));
        let source = std::error::Error::source(&update).expect("update source preserved");
        assert!(source.downcast_ref::<Box<yt_dlp::error::Error>>().is_some());
    }

    #[test]
    fn config_errors_include_path_and_field_context() {
        let malformed: toml::de::Error =
            toml::from_str::<toml::Value>("not = [valid").expect_err("invalid TOML");
        let err = Error::ConfigMalformed {
            path: PathBuf::from("cfg/config.toml"),
            source: Box::new(malformed),
        };
        assert!(err.to_string().contains("cfg/config.toml"));
        assert!(err.to_string().contains("malformed"));
        assert!(std::error::Error::source(&err).is_some());

        let invalid = Error::ConfigInvalid {
            path: PathBuf::from("cfg/config.toml"),
            field: "confidence_floor",
            detail: "must be in 0..=100".to_owned(),
        };
        let message = invalid.to_string();
        assert!(message.contains("cfg/config.toml"));
        assert!(message.contains("confidence_floor"));
        assert!(message.contains("0..=100"));

        let queue = Error::InvalidQueueConfig {
            field: "max_auto_batch",
            detail: "must be at least 1".to_owned(),
        };
        assert!(queue.to_string().contains("max_auto_batch"));
    }

    #[test]
    fn redact_urls_replaces_http_and_https_urls() {
        assert_eq!(
            redact_urls("a https://one.test/x?token=1 b http://two.test/y c"),
            "a [redacted-url] b [redacted-url] c"
        );
        assert_eq!(redact_urls("no urls here"), "no urls here");
    }

    #[test]
    fn redact_urls_handles_uppercase_schemes_and_newlines() {
        let message = "first HTTPS://one.test/x?token=1\nsecond http://two.test/y";
        assert_eq!(
            redact_urls(message),
            "first [redacted-url]\nsecond [redacted-url]"
        );
    }
}
