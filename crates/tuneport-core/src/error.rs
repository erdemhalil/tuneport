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

    #[error("could not resolve the system config directory for the Spotify token store")]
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
}
