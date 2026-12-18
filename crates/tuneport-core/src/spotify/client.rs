//! Authenticated Spotify client: access-token lifecycle, refresh-token
//! persistence, and authorized JSON request plumbing for library calls.

use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::{Client, StatusCode};
use serde::de::DeserializeOwned;
use tokio::sync::Mutex;

use super::callback::LoopbackCallback;
use super::oauth::{
    DEFAULT_REDIRECT_URI, RefreshTokenParams, TOKEN_ENDPOINT, TokenExchangeParams, TokenResponse,
    authorization_url, exchange_authorization_code, refresh_access_token,
};
use super::open_in_browser;
use super::pkce::{Pkce, generate_state};
use super::token_store::TokenStore;
use crate::error::{Error, Result};

/// Production Spotify Web API base URL.
pub const API_BASE_URL: &str = "https://api.spotify.com";

/// Refresh proactively once less than this much access-token validity remains.
const PROACTIVE_REFRESH_MARGIN: Duration = Duration::from_secs(60);

/// At most one retry after honoring a 429 `Retry-After`, so a persistent
/// rate limit cannot loop forever.
const MAX_RATE_LIMIT_RETRIES: u8 = 1;

/// Longest `Retry-After` delay honored in-process. Longer waits are surfaced
/// as [`Error::RateLimited`] immediately instead of blocking a request (and
/// potentially the UI) for an unbounded time.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

/// Configuration for a [`SpotifyClient`].
///
/// Client id and redirect URI come from app config (`spotify_client_id`,
/// `spotify_redirect_uri`); tests and callers may override the endpoints and
/// token file path explicitly.
#[derive(Clone, Debug)]
pub struct SpotifyClientConfig {
    pub client_id: String,
    pub redirect_uri: String,
    pub token_endpoint: String,
    pub api_base_url: String,
    pub token_file: PathBuf,
}

impl SpotifyClientConfig {
    /// Builds a config with production Spotify endpoints, the default
    /// loopback redirect URI, and the default token file location under
    /// `{config_dir}/tuneport/spotify_token.json`.
    pub fn new(client_id: impl Into<String>) -> Result<Self> {
        let token_file = TokenStore::default_location()?.path().to_owned();
        Ok(Self {
            client_id: client_id.into(),
            redirect_uri: DEFAULT_REDIRECT_URI.to_owned(),
            token_endpoint: TOKEN_ENDPOINT.to_owned(),
            api_base_url: API_BASE_URL.to_owned(),
            token_file,
        })
    }
}

struct AccessToken {
    value: String,
    expires_at: Instant,
}

impl AccessToken {
    fn from_response(response: &TokenResponse) -> Self {
        let now = Instant::now();
        let expires_at = now
            .checked_add(Duration::from_secs(response.expires_in))
            .unwrap_or(now);
        Self {
            value: response.access_token.clone(),
            expires_at,
        }
    }

    fn is_fresh(&self, now: Instant) -> bool {
        self.expires_at
            .checked_duration_since(now)
            .is_some_and(|remaining| remaining >= PROACTIVE_REFRESH_MARGIN)
    }
}

struct Session {
    refresh_token: String,
    access: Option<AccessToken>,
}

/// Authenticated Spotify client.
///
/// The refresh token is persisted through [`TokenStore`]; access tokens live
/// only in memory. Concurrent refreshes are serialized by an async mutex.
pub struct SpotifyClient {
    http: Client,
    config: SpotifyClientConfig,
    token_store: TokenStore,
    session: Mutex<Session>,
}

impl fmt::Debug for SpotifyClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpotifyClient")
            .field("client_id", &self.config.client_id)
            .field("redirect_uri", &self.config.redirect_uri)
            .field("token_endpoint", &self.config.token_endpoint)
            .field("api_base_url", &self.config.api_base_url)
            .field("token_file", &self.config.token_file)
            .finish_non_exhaustive()
    }
}

impl SpotifyClient {
    /// Runs the full Authorization Code with PKCE flow: opens the system
    /// browser, waits for the loopback callback, exchanges the code, persists
    /// the refresh token, and returns an authenticated client.
    pub async fn authorize(config: SpotifyClientConfig) -> Result<Self> {
        Self::authorize_with_opener(config, open_in_browser).await
    }

    async fn authorize_with_opener<F>(config: SpotifyClientConfig, open_browser: F) -> Result<Self>
    where
        F: FnOnce(&str) -> Result<()>,
    {
        let state = generate_state()?;
        let pkce = Pkce::generate()?;
        let callback =
            LoopbackCallback::bind_redirect_uri(&config.redirect_uri, state.clone()).await?;
        let redirect_uri = callback.redirect_uri().to_owned();
        let authorize_url =
            authorization_url(&config.client_id, &redirect_uri, &state, pkce.challenge());

        open_browser(&authorize_url)?;
        let code = callback.wait_for_code().await?;

        let http = Client::new();
        let params = TokenExchangeParams {
            client_id: &config.client_id,
            code: &code,
            redirect_uri: &redirect_uri,
            code_verifier: pkce.verifier(),
        };
        let outcome = exchange_authorization_code(&http, &config.token_endpoint, &params).await?;
        let refresh_token = outcome
            .token
            .refresh_token
            .clone()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| Error::MissingRefreshToken {
                endpoint: config.token_endpoint.clone(),
            })?;

        let token_store = TokenStore::at(&config.token_file);
        token_store.save_refresh_token(&refresh_token).await?;
        let access = Some(AccessToken::from_response(&outcome.token));

        Ok(Self {
            http,
            config,
            token_store,
            session: Mutex::new(Session {
                refresh_token,
                access,
            }),
        })
    }

    /// Creates a client from a previously persisted refresh token. The first
    /// request refreshes an access token. A missing persisted token returns
    /// [`Error::ReconnectRequired`]; a malformed token file returns
    /// [`Error::TokenStoreMalformed`] (whose message directs the user to
    /// reconnect Spotify).
    pub async fn from_saved_token(config: SpotifyClientConfig) -> Result<Self> {
        let token_store = TokenStore::at(&config.token_file);
        let refresh_token =
            token_store
                .load_refresh_token()
                .await?
                .ok_or_else(|| Error::ReconnectRequired {
                    reason: "no saved Spotify refresh token; connect Spotify to sign in".to_owned(),
                })?;
        Ok(Self {
            http: Client::new(),
            config,
            token_store,
            session: Mutex::new(Session {
                refresh_token,
                access: None,
            }),
        })
    }

    /// Performs an authorized `GET` against a path relative to the configured
    /// API base URL and decodes the JSON response.
    ///
    /// Handles proactive token refresh, one reactive refresh on HTTP 401
    /// (then returns [`Error::ReconnectRequired`] on a second 401), one retry
    /// honoring HTTP 429 `Retry-After` (seconds or HTTP-date), and maps other
    /// failures to contextual core errors without exposing response bodies.
    pub async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let url = self.api_url(path);
        let mut token = self.ensure_access_token().await?;
        let mut refreshed_after_401 = false;
        let mut retried_after_429: u8 = 0;

        loop {
            let response = self
                .http
                .get(&url)
                .bearer_auth(&token)
                .send()
                .await
                .map_err(|source| Error::Http {
                    endpoint: url.clone(),
                    source,
                })?;
            let status = response.status();

            if status == StatusCode::UNAUTHORIZED {
                if refreshed_after_401 {
                    return Err(Error::ReconnectRequired {
                        reason:
                            "Spotify rejected the refreshed access token; reconnect Spotify to sign in"
                                .to_owned(),
                    });
                }
                refreshed_after_401 = true;
                token = self.refresh_after_unauthorized(&token).await?;
                continue;
            }

            if status == StatusCode::TOO_MANY_REQUESTS {
                let retry_after = parse_retry_after(response.headers());
                let retry_after_secs = retry_after.map(duration_ceil_secs);
                let retryable = retried_after_429 < MAX_RATE_LIMIT_RETRIES;
                let Some(delay) =
                    retry_after.filter(|delay| retryable && *delay <= MAX_RETRY_AFTER)
                else {
                    return Err(Error::RateLimited {
                        endpoint: url,
                        retry_after_secs,
                    });
                };
                retried_after_429 += 1;
                tracing::debug!(
                    endpoint = %url,
                    retry_after_secs,
                    "Spotify API rate limited request; honoring Retry-After"
                );
                tokio::time::sleep(delay).await;
                continue;
            }

            if !status.is_success() {
                return Err(Error::ApiStatus {
                    endpoint: url,
                    status: status.as_u16(),
                });
            }

            let body = response.bytes().await.map_err(|source| Error::Http {
                endpoint: url.clone(),
                source,
            })?;
            return serde_json::from_slice(&body).map_err(|source| Error::ApiDecode {
                endpoint: url,
                source,
            });
        }
    }

    pub(super) fn api_url(&self, path: &str) -> String {
        let base = self.config.api_base_url.trim_end_matches('/');
        let path = path.trim_start_matches('/');
        format!("{base}/{path}")
    }

    async fn ensure_access_token(&self) -> Result<String> {
        let mut session = self.session.lock().await;
        if let Some(access) = session.access.as_ref()
            && access.is_fresh(Instant::now())
        {
            return Ok(access.value.clone());
        }
        self.refresh_session(&mut session).await?;
        session
            .access
            .as_ref()
            .map(|access| access.value.clone())
            .ok_or_else(|| Error::ReconnectRequired {
                reason: "Spotify token refresh did not produce an access token".to_owned(),
            })
    }

    async fn refresh_after_unauthorized(&self, failed_token: &str) -> Result<String> {
        let mut session = self.session.lock().await;
        if let Some(access) = session.access.as_ref()
            && access.value != failed_token
            && access.is_fresh(Instant::now())
        {
            return Ok(access.value.clone());
        }
        self.refresh_session(&mut session).await?;
        session
            .access
            .as_ref()
            .map(|access| access.value.clone())
            .ok_or_else(|| Error::ReconnectRequired {
                reason: "Spotify token refresh did not produce an access token".to_owned(),
            })
    }

    async fn refresh_session(&self, session: &mut Session) -> Result<()> {
        tracing::debug!(
            endpoint = %self.config.token_endpoint,
            "refreshing Spotify access token"
        );
        let params = RefreshTokenParams {
            client_id: &self.config.client_id,
            refresh_token: &session.refresh_token,
        };
        let token = refresh_access_token(&self.http, &self.config.token_endpoint, &params).await?;

        if let Some(rotated) = token
            .refresh_token
            .clone()
            .filter(|value| !value.is_empty())
        {
            self.token_store.save_refresh_token(&rotated).await?;
            session.refresh_token = rotated;
        }
        session.access = Some(AccessToken::from_response(&token));
        tracing::debug!(
            endpoint = %self.config.token_endpoint,
            expires_in = token.expires_in,
            "Spotify access token refreshed"
        );
        Ok(())
    }
}

fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?;
    parse_retry_after_value(value)
}

fn parse_retry_after_value(value: &str) -> Option<Duration> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if value.bytes().all(|byte| byte.is_ascii_digit()) {
        return value.parse::<u64>().ok().map(Duration::from_secs);
    }
    let date = httpdate::parse_http_date(value).ok()?;
    match date.duration_since(SystemTime::now()) {
        Ok(duration) => Some(duration),
        Err(_) => Some(Duration::ZERO),
    }
}

fn duration_ceil_secs(duration: Duration) -> u64 {
    duration.as_secs() + u64::from(duration.subsec_nanos() > 0)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::spotify::test_support::{ScriptedResponse, TestDir, TestServer};

    fn free_loopback_port() -> u16 {
        let probe = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        probe.local_addr().unwrap().port()
    }

    fn token_body(access: &str, expires_in: u64, refresh: Option<&str>) -> String {
        let mut body = json!({
            "access_token": access,
            "token_type": "Bearer",
            "expires_in": expires_in,
            "scope": "user-library-read playlist-read-private user-read-email user-read-private"
        });
        if let Some(refresh) = refresh {
            body["refresh_token"] = json!(refresh);
        }
        body.to_string()
    }

    fn base_config(server: &TestServer, dir: &TestDir) -> SpotifyClientConfig {
        SpotifyClientConfig {
            client_id: "client-123".to_owned(),
            redirect_uri: DEFAULT_REDIRECT_URI.to_owned(),
            token_endpoint: server.url("/token"),
            api_base_url: server.base_url().to_owned(),
            token_file: dir.path().join("tuneport").join("spotify_token.json"),
        }
    }

    fn client_with_session(
        config: SpotifyClientConfig,
        refresh_token: &str,
        access: Option<(&str, Duration)>,
    ) -> SpotifyClient {
        let access = access.map(|(value, ttl)| AccessToken {
            value: value.to_owned(),
            expires_at: Instant::now() + ttl,
        });
        SpotifyClient {
            http: Client::new(),
            token_store: TokenStore::at(&config.token_file),
            config,
            session: Mutex::new(Session {
                refresh_token: refresh_token.to_owned(),
                access,
            }),
        }
    }

    fn opener_for_callback(
        redirect_uri: String,
        code: &'static str,
        state_override: Option<&'static str>,
    ) -> impl FnOnce(&str) -> Result<()> {
        move |authorize_url: &str| -> Result<()> {
            let parsed = url::Url::parse(authorize_url).expect("valid authorize URL");
            assert_eq!(parsed.path(), "/authorize");
            let pairs: Vec<(String, String)> = parsed
                .query_pairs()
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect();
            let state = pairs
                .iter()
                .find(|(key, _)| key == "state")
                .map(|(_, value)| value.clone())
                .expect("authorize URL has state");
            assert_eq!(pairs.iter().filter(|(key, _)| key == "state").count(), 1);
            let method = pairs
                .iter()
                .find(|(key, _)| key == "code_challenge_method")
                .map(|(_, value)| value.as_str());
            assert_eq!(method, Some("S256"));
            assert!(
                pairs
                    .iter()
                    .any(|(key, value)| key == "scope" && value.contains("user-library-read"))
            );
            assert!(!pairs.iter().any(|(key, _)| key == "client_secret"));

            let callback_uri = url::Url::parse(&redirect_uri).expect("valid redirect URI");
            let port = callback_uri.port().expect("redirect URI has port");
            let callback_path = callback_uri.path().to_owned();
            let returned_state = state_override.unwrap_or(&state).to_owned();
            let handle = tokio::runtime::Handle::current();
            handle.spawn(async move {
                let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .expect("connect loopback callback");
                let request = format!(
                    "GET {callback_path}?code={code}&state={returned_state} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
                );
                stream
                    .write_all(request.as_bytes())
                    .await
                    .expect("write callback request");
                let mut response = String::new();
                stream
                    .read_to_string(&mut response)
                    .await
                    .expect("read callback response");
            });
            Ok(())
        }
    }

    #[test]
    fn config_defaults_match_spec() {
        let config = SpotifyClientConfig::new("client-123").unwrap();
        assert_eq!(config.client_id, "client-123");
        assert_eq!(config.redirect_uri, DEFAULT_REDIRECT_URI);
        assert_eq!(config.token_endpoint, TOKEN_ENDPOINT);
        assert_eq!(config.api_base_url, API_BASE_URL);
        assert!(
            config
                .token_file
                .ends_with(PathBuf::from("tuneport").join("spotify_token.json"))
        );
    }

    #[tokio::test]
    async fn authorize_flow_exchanges_persists_refresh_token_and_uses_in_memory_access() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            ScriptedResponse::json(
                200,
                token_body("flow-access-token", 3600, Some("flow-refresh-token")),
            ),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
        ])
        .await;
        let port = free_loopback_port();
        let mut config = base_config(&server, &dir);
        config.redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let redirect_uri = config.redirect_uri.clone();
        let token_file = config.token_file.clone();

        let client = SpotifyClient::authorize_with_opener(
            config,
            opener_for_callback(redirect_uri.clone(), "flow-auth-code", None),
        )
        .await
        .unwrap();

        let debug = format!("{client:?}");
        assert!(!debug.contains("flow-access-token"));
        assert!(!debug.contains("flow-refresh-token"));

        let stored: Value = serde_json::from_slice(&std::fs::read(&token_file).unwrap()).unwrap();
        assert_eq!(stored["version"], 1);
        assert_eq!(stored["refresh_token"], "flow-refresh-token");
        let loaded = TokenStore::at(&token_file)
            .load_refresh_token()
            .await
            .unwrap();
        assert_eq!(loaded.as_deref(), Some("flow-refresh-token"));

        let response: Value = client.get_json("/v1/test").await.unwrap();
        assert_eq!(response["ok"], true);

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        let token_request = &requests[0];
        assert_eq!(token_request.method, "POST");
        assert_eq!(token_request.path, "/token");
        assert!(token_request.authorization.is_none());
        let fields = token_request.form_fields();
        assert_eq!(fields.len(), 5);
        assert_eq!(
            fields[0],
            ("grant_type".into(), "authorization_code".into())
        );
        assert_eq!(fields[1], ("code".into(), "flow-auth-code".into()));
        assert_eq!(fields[2], ("redirect_uri".into(), redirect_uri));
        assert_eq!(fields[3], ("client_id".into(), "client-123".into()));
        assert_eq!(fields[4].0, "code_verifier");
        assert_eq!(fields[4].1.len(), 43);
        assert!(!token_request.body.contains("client_secret"));

        let api_request = &requests[1];
        assert_eq!(api_request.method, "GET");
        assert_eq!(api_request.path, "/v1/test");
        assert_eq!(
            api_request.authorization.as_deref(),
            Some("Bearer flow-access-token")
        );
    }

    #[tokio::test]
    async fn authorize_flow_rejects_state_mismatch_before_token_exchange() {
        let dir = TestDir::new();
        let server = TestServer::start(Vec::new()).await;
        let port = free_loopback_port();
        let mut config = base_config(&server, &dir);
        config.redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let token_file = config.token_file.clone();

        let error = SpotifyClient::authorize_with_opener(
            config,
            opener_for_callback(
                format!("http://127.0.0.1:{port}/callback"),
                "flow-auth-code",
                Some("wrong-state"),
            ),
        )
        .await
        .unwrap_err();

        assert!(matches!(error, Error::StateMismatch));
        assert!(server.requests().is_empty());
        assert!(!token_file.exists());
    }

    #[tokio::test]
    async fn refresh_grant_rotates_and_persists_new_refresh_token() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            ScriptedResponse::json(
                200,
                token_body("new-access-token", 3600, Some("new-refresh-token")),
            ),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
        ])
        .await;
        let config = base_config(&server, &dir);
        let store = TokenStore::at(&config.token_file);
        store.save_refresh_token("old-refresh-token").await.unwrap();
        let client = client_with_session(config, "old-refresh-token", None);

        let first: Value = client.get_json("/v1/test").await.unwrap();
        assert_eq!(first["ok"], true);
        assert_eq!(
            store.load_refresh_token().await.unwrap().as_deref(),
            Some("new-refresh-token")
        );

        let second: Value = client.get_json("/v1/test").await.unwrap();
        assert_eq!(second["ok"], true);

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        let refresh_request = &requests[0];
        assert_eq!(refresh_request.method, "POST");
        assert_eq!(refresh_request.path, "/token");
        assert!(refresh_request.authorization.is_none());
        assert!(
            refresh_request
                .content_type
                .as_deref()
                .unwrap_or_default()
                .starts_with("application/x-www-form-urlencoded")
        );
        assert_eq!(
            refresh_request.form_fields(),
            vec![
                ("grant_type".into(), "refresh_token".into()),
                ("refresh_token".into(), "old-refresh-token".into()),
                ("client_id".into(), "client-123".into()),
            ]
        );
        assert!(!refresh_request.body.contains("client_secret"));
        assert_eq!(requests[1].path, "/v1/test");
        assert_eq!(
            requests[1].authorization.as_deref(),
            Some("Bearer new-access-token")
        );
        assert_eq!(requests[2].path, "/v1/test");
        assert_eq!(
            requests[2].authorization.as_deref(),
            Some("Bearer new-access-token")
        );
    }

    #[tokio::test]
    async fn refresh_grant_without_rotated_token_keeps_existing_refresh_token() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            ScriptedResponse::json(200, token_body("new-access-token", 3600, None)),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
        ])
        .await;
        let config = base_config(&server, &dir);
        let store = TokenStore::at(&config.token_file);
        store
            .save_refresh_token("stable-refresh-token")
            .await
            .unwrap();
        let client = client_with_session(config, "stable-refresh-token", None);

        let _: Value = client.get_json("/v1/test").await.unwrap();

        assert_eq!(
            store.load_refresh_token().await.unwrap().as_deref(),
            Some("stable-refresh-token")
        );
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0].form_fields(),
            vec![
                ("grant_type".into(), "refresh_token".into()),
                ("refresh_token".into(), "stable-refresh-token".into()),
                ("client_id".into(), "client-123".into()),
            ]
        );
    }

    #[tokio::test]
    async fn rotated_refresh_token_is_persisted_before_use_and_aborts_on_save_failure() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            ScriptedResponse::json(
                200,
                token_body("new-access-token", 3600, Some("rotated-refresh-token")),
            ),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
        ])
        .await;
        let mut config = base_config(&server, &dir);
        // Point the token file at an existing directory so the atomic rename
        // (persisting the rotated token) fails.
        let token_file = dir.path().join("token-file-is-a-directory");
        std::fs::create_dir_all(&token_file).unwrap();
        config.token_file = token_file;
        let client = client_with_session(config, "old-refresh-token", None);

        let error = client.get_json::<Value>("/v1/test").await.unwrap_err();

        match &error {
            Error::TokenStore { operation, .. } => assert_eq!(*operation, "replace token file"),
            other => panic!("unexpected error: {other:?}"),
        }
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains("old-refresh-token"));
        assert!(!rendered.contains("rotated-refresh-token"));
        assert!(!rendered.contains("new-access-token"));

        let requests = server.requests();
        assert_eq!(
            requests.len(),
            1,
            "no API request may be sent before the rotated refresh token is persisted"
        );
        assert_eq!(requests[0].path, "/token");
        let session = client.session.lock().await;
        assert_eq!(session.refresh_token, "old-refresh-token");
        assert!(session.access.is_none());
    }

    #[tokio::test]
    async fn proactive_refresh_triggers_below_60s_remaining() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            ScriptedResponse::json(200, token_body("fresh-access-token", 3600, None)),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
        ])
        .await;
        let config = base_config(&server, &dir);
        TokenStore::at(&config.token_file)
            .save_refresh_token("initial-refresh-token")
            .await
            .unwrap();
        let client = client_with_session(
            config,
            "initial-refresh-token",
            Some(("expiring-access-token", Duration::from_secs(30))),
        );

        let _: Value = client.get_json("/v1/test").await.unwrap();

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/token");
        assert_eq!(
            requests[1].authorization.as_deref(),
            Some("Bearer fresh-access-token")
        );
    }

    #[tokio::test]
    async fn no_proactive_refresh_above_60s_remaining() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![ScriptedResponse::json(200, r#"{"ok":true}"#)]).await;
        let config = base_config(&server, &dir);
        let client = client_with_session(
            config,
            "initial-refresh-token",
            Some(("valid-access-token", Duration::from_secs(3600))),
        );

        let _: Value = client.get_json("/v1/test").await.unwrap();

        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].path, "/v1/test");
        assert_eq!(
            requests[0].authorization.as_deref(),
            Some("Bearer valid-access-token")
        );
    }

    #[tokio::test]
    async fn concurrent_requests_serialize_refresh_once() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            ScriptedResponse::json(200, token_body("shared-access-token", 3600, None)),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
        ])
        .await;
        let config = base_config(&server, &dir);
        let client = client_with_session(config, "initial-refresh-token", None);

        let (left, right) = tokio::join!(
            client.get_json::<Value>("/v1/a"),
            client.get_json::<Value>("/v1/b")
        );
        assert_eq!(left.unwrap()["ok"], true);
        assert_eq!(right.unwrap()["ok"], true);

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        let token_requests = requests
            .iter()
            .filter(|request| request.path == "/token")
            .count();
        assert_eq!(token_requests, 1, "concurrent calls must share one refresh");
        let api_requests = requests
            .iter()
            .filter(|request| request.path.starts_with("/v1/"))
            .count();
        assert_eq!(api_requests, 2);
    }

    #[tokio::test]
    async fn reactive_refresh_on_401_retries_once_and_succeeds() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            ScriptedResponse::json(401, r#"{"error":{"status":401}}"#),
            ScriptedResponse::json(
                200,
                token_body(
                    "refreshed-access-token",
                    3600,
                    Some("rotated-refresh-token"),
                ),
            ),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
        ])
        .await;
        let config = base_config(&server, &dir);
        let store = TokenStore::at(&config.token_file);
        store.save_refresh_token("old-refresh-token").await.unwrap();
        let client = client_with_session(
            config,
            "old-refresh-token",
            Some(("stale-access-token", Duration::from_secs(3600))),
        );

        let response: Value = client.get_json("/v1/test").await.unwrap();
        assert_eq!(response["ok"], true);

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].path, "/v1/test");
        assert_eq!(
            requests[0].authorization.as_deref(),
            Some("Bearer stale-access-token")
        );
        assert_eq!(requests[1].method, "POST");
        assert_eq!(requests[1].path, "/token");
        assert_eq!(
            requests[1].form_fields(),
            vec![
                ("grant_type".into(), "refresh_token".into()),
                ("refresh_token".into(), "old-refresh-token".into()),
                ("client_id".into(), "client-123".into()),
            ]
        );
        assert_eq!(requests[2].path, "/v1/test");
        assert_eq!(
            requests[2].authorization.as_deref(),
            Some("Bearer refreshed-access-token")
        );
        assert_eq!(
            store.load_refresh_token().await.unwrap().as_deref(),
            Some("rotated-refresh-token")
        );
    }

    #[tokio::test]
    async fn second_401_after_refresh_returns_reconnect_required_and_stops() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            ScriptedResponse::json(401, r#"{"error":{"status":401}}"#),
            ScriptedResponse::json(200, token_body("refreshed-access-token", 3600, None)),
            ScriptedResponse::json(401, r#"{"error":{"status":401}}"#),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
        ])
        .await;
        let config = base_config(&server, &dir);
        let client = client_with_session(
            config,
            "old-refresh-token",
            Some(("stale-access-token", Duration::from_secs(3600))),
        );

        let error = client.get_json::<Value>("/v1/test").await.unwrap_err();

        match &error {
            Error::ReconnectRequired { reason } => {
                assert!(reason.to_lowercase().contains("reconnect"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        let rendered = format!("{error} {error:?}");
        assert!(rendered.to_lowercase().contains("reconnect"));
        assert!(!rendered.contains("stale-access-token"));
        assert!(!rendered.contains("refreshed-access-token"));
        assert!(!rendered.contains("old-refresh-token"));

        let requests = server.requests();
        assert_eq!(requests.len(), 3, "must not retry after the second 401");
        assert_eq!(requests[0].path, "/v1/test");
        assert_eq!(requests[1].path, "/token");
        assert_eq!(requests[2].path, "/v1/test");
        assert_eq!(
            requests[2].authorization.as_deref(),
            Some("Bearer refreshed-access-token")
        );
    }

    #[tokio::test]
    async fn rate_limit_429_honors_retry_after_seconds_then_succeeds() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            ScriptedResponse::json(429, r#"{"error":{"status":429}}"#)
                .with_header("retry-after", "1"),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
        ])
        .await;
        let config = base_config(&server, &dir);
        let client = client_with_session(
            config,
            "initial-refresh-token",
            Some(("valid-access-token", Duration::from_secs(3600))),
        );

        let started = Instant::now();
        let response: Value = client.get_json("/v1/test").await.unwrap();
        let elapsed = started.elapsed();

        assert_eq!(response["ok"], true);
        assert!(
            elapsed >= Duration::from_millis(900),
            "Retry-After: 1 should delay the retry, elapsed={elapsed:?}"
        );
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().all(|request| request.path == "/v1/test"));
        assert_eq!(
            requests[1].authorization.as_deref(),
            Some("Bearer valid-access-token")
        );
    }

    #[tokio::test]
    async fn repeated_429_returns_rate_limited_and_stops_after_one_retry() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            ScriptedResponse::json(429, r#"{}"#).with_header("retry-after", "0"),
            ScriptedResponse::json(429, r#"{}"#).with_header("retry-after", "0"),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
        ])
        .await;
        let config = base_config(&server, &dir);
        let client = client_with_session(
            config,
            "initial-refresh-token",
            Some(("valid-access-token", Duration::from_secs(3600))),
        );

        let error = client.get_json::<Value>("/v1/test").await.unwrap_err();

        match &error {
            Error::RateLimited {
                endpoint,
                retry_after_secs,
            } => {
                assert_eq!(endpoint, &server.url("/v1/test"));
                assert_eq!(*retry_after_secs, Some(0));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        let requests = server.requests();
        assert_eq!(requests.len(), 2, "one retry only");
    }

    #[tokio::test]
    async fn rate_limit_without_retry_after_returns_rate_limited_without_retry() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![ScriptedResponse::json(429, r#"{}"#)]).await;
        let config = base_config(&server, &dir);
        let client = client_with_session(
            config,
            "initial-refresh-token",
            Some(("valid-access-token", Duration::from_secs(3600))),
        );

        let error = client.get_json::<Value>("/v1/test").await.unwrap_err();
        match &error {
            Error::RateLimited {
                endpoint,
                retry_after_secs,
            } => {
                assert_eq!(endpoint, &server.url("/v1/test"));
                assert_eq!(*retry_after_secs, None);
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn rate_limit_retry_after_above_cap_returns_rate_limited_without_sleeping() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            ScriptedResponse::json(429, r#"{}"#).with_header("retry-after", "120"),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
        ])
        .await;
        let config = base_config(&server, &dir);
        let client = client_with_session(
            config,
            "initial-refresh-token",
            Some(("valid-access-token", Duration::from_secs(3600))),
        );

        let started = Instant::now();
        let error = client.get_json::<Value>("/v1/test").await.unwrap_err();
        let elapsed = started.elapsed();

        match &error {
            Error::RateLimited {
                endpoint,
                retry_after_secs,
            } => {
                assert_eq!(endpoint, &server.url("/v1/test"));
                assert_eq!(*retry_after_secs, Some(120));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(
            elapsed < Duration::from_secs(1),
            "over-cap Retry-After must not sleep, elapsed={elapsed:?}"
        );
        assert_eq!(
            server.requests().len(),
            1,
            "over-cap Retry-After must not retry in-process"
        );
    }

    #[tokio::test]
    async fn other_non_2xx_maps_to_contextual_error_without_response_body() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![ScriptedResponse::json(
            503,
            r#"{"error":"body-secret-sentinel"}"#,
        )])
        .await;
        let config = base_config(&server, &dir);
        let client = client_with_session(
            config,
            "initial-refresh-token",
            Some(("valid-access-token", Duration::from_secs(3600))),
        );

        let error = client.get_json::<Value>("/v1/test").await.unwrap_err();
        match &error {
            Error::ApiStatus { endpoint, status } => {
                assert_eq!(endpoint, &server.url("/v1/test"));
                assert_eq!(*status, 503);
            }
            other => panic!("unexpected error: {other:?}"),
        }
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains("body-secret-sentinel"));
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn invalid_json_response_maps_to_contextual_decode_error() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![ScriptedResponse::json(200, "not json")]).await;
        let config = base_config(&server, &dir);
        let client = client_with_session(
            config,
            "initial-refresh-token",
            Some(("valid-access-token", Duration::from_secs(3600))),
        );

        let error = client.get_json::<Value>("/v1/test").await.unwrap_err();
        match &error {
            Error::ApiDecode { endpoint, .. } => {
                assert_eq!(endpoint, &server.url("/v1/test"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn network_error_maps_to_http_error_with_endpoint_context() {
        let dir = TestDir::new();
        let probe = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = probe.local_addr().unwrap();
        drop(probe);
        let mut config = base_config_unused(&dir);
        config.api_base_url = format!("http://{addr}");
        let client = client_with_session(
            config,
            "initial-refresh-token",
            Some(("valid-access-token", Duration::from_secs(3600))),
        );

        let error = client.get_json::<Value>("/v1/test").await.unwrap_err();
        match &error {
            Error::Http { endpoint, .. } => {
                assert_eq!(endpoint, &format!("http://{addr}/v1/test"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    fn base_config_unused(dir: &TestDir) -> SpotifyClientConfig {
        SpotifyClientConfig {
            client_id: "client-123".to_owned(),
            redirect_uri: DEFAULT_REDIRECT_URI.to_owned(),
            token_endpoint: "http://127.0.0.1:1/token".to_owned(),
            api_base_url: API_BASE_URL.to_owned(),
            token_file: dir.path().join("tuneport").join("spotify_token.json"),
        }
    }

    #[tokio::test]
    async fn from_saved_token_missing_requires_reconnect() {
        let dir = TestDir::new();
        let config = base_config_unused(&dir);

        let error = SpotifyClient::from_saved_token(config).await.unwrap_err();

        match &error {
            Error::ReconnectRequired { reason } => {
                assert!(reason.to_lowercase().contains("connect"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn from_saved_token_malformed_requires_reconnect() {
        let dir = TestDir::new();
        let config = base_config_unused(&dir);
        std::fs::create_dir_all(config.token_file.parent().unwrap()).unwrap();
        std::fs::write(&config.token_file, b"{not valid json").unwrap();

        let error = SpotifyClient::from_saved_token(config).await.unwrap_err();

        match &error {
            Error::TokenStoreMalformed { .. } => {}
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(error.to_string().to_lowercase().contains("reconnect"));
    }

    #[tokio::test]
    async fn from_saved_token_loads_persisted_token_for_first_refresh() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            ScriptedResponse::json(200, token_body("saved-access-token", 3600, None)),
            ScriptedResponse::json(200, r#"{"ok":true}"#),
        ])
        .await;
        let config = base_config(&server, &dir);
        TokenStore::at(&config.token_file)
            .save_refresh_token("saved-refresh-token")
            .await
            .unwrap();

        let client = SpotifyClient::from_saved_token(config).await.unwrap();
        let _: Value = client.get_json("/v1/test").await.unwrap();

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].path, "/token");
        assert_eq!(
            requests[0].form_fields(),
            vec![
                ("grant_type".into(), "refresh_token".into()),
                ("refresh_token".into(), "saved-refresh-token".into()),
                ("client_id".into(), "client-123".into()),
            ]
        );
        assert_eq!(requests[1].path, "/v1/test");
    }

    #[test]
    fn retry_after_parser_handles_seconds_http_date_past_and_invalid() {
        assert_eq!(parse_retry_after_value("0"), Some(Duration::from_secs(0)));
        assert_eq!(
            parse_retry_after_value(" 42 "),
            Some(Duration::from_secs(42))
        );

        let future = SystemTime::now() + Duration::from_secs(3);
        let parsed = parse_retry_after_value(&httpdate::fmt_http_date(future)).unwrap();
        assert!(parsed >= Duration::from_secs(1) && parsed <= Duration::from_secs(3));

        let past = SystemTime::now() - Duration::from_secs(10);
        assert_eq!(
            parse_retry_after_value(&httpdate::fmt_http_date(past)),
            Some(Duration::ZERO)
        );

        assert_eq!(parse_retry_after_value(""), None);
        assert_eq!(parse_retry_after_value("soon"), None);
        assert_eq!(parse_retry_after_value("-1"), None);
    }

    #[test]
    fn access_token_freshness_uses_60s_margin() {
        let config = SpotifyClientConfig {
            client_id: "client".into(),
            redirect_uri: DEFAULT_REDIRECT_URI.into(),
            token_endpoint: TOKEN_ENDPOINT.into(),
            api_base_url: API_BASE_URL.into(),
            token_file: PathBuf::from("unused.json"),
        };
        let now = Instant::now();
        let fresh = client_with_session(
            config.clone(),
            "refresh",
            Some(("access", Duration::from_secs(30))),
        );
        assert!(
            !fresh
                .session
                .blocking_lock()
                .access
                .as_ref()
                .unwrap()
                .is_fresh(now)
        );

        let stale = client_with_session(
            config,
            "refresh",
            Some(("access", Duration::from_secs(3600))),
        );
        assert!(
            stale
                .session
                .blocking_lock()
                .access
                .as_ref()
                .unwrap()
                .is_fresh(now)
        );
    }
}
