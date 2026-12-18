use std::fmt;

use reqwest::Client;
use serde::Deserialize;

use crate::error::{Error, Result};

/// Spotify authorization endpoint.
pub const AUTHORIZE_ENDPOINT: &str = "https://accounts.spotify.com/authorize";

/// Spotify token endpoint.
pub const TOKEN_ENDPOINT: &str = "https://accounts.spotify.com/api/token";

/// Default loopback redirect URI registered in the Spotify dashboard.
pub const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:8765/callback";

/// Exact read-only scopes required by the spec (parity with the TS app).
pub const SCOPES: &[&str] = &[
    "user-library-read",
    "playlist-read-private",
    "user-read-email",
    "user-read-private",
];

/// Builds the PKCE authorization URL.
pub fn authorization_url(
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
) -> String {
    let scope = SCOPES.join(" ");
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", &scope)
        .append_pair("state", state)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", code_challenge)
        .finish();
    // RFC 6749 allows '+' for spaces in form-encoded query strings; prefer %20
    // to match Spotify's documented authorize examples.
    format!("{AUTHORIZE_ENDPOINT}?{}", query.replace('+', "%20"))
}

/// Parameters for the PKCE authorization-code token exchange.
pub struct TokenExchangeParams<'a> {
    pub client_id: &'a str,
    pub code: &'a str,
    pub redirect_uri: &'a str,
    pub code_verifier: &'a str,
}

impl fmt::Debug for TokenExchangeParams<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenExchangeParams")
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .field("code_len", &self.code.len())
            .field("code_verifier_len", &self.code_verifier.len())
            .finish()
    }
}

/// Token payload parsed from a successful token-endpoint response.
#[derive(Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
    pub token_type: String,
    pub expires_in: u64,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

impl fmt::Debug for TokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenResponse")
            .field("token_type", &self.token_type)
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .field("access_token_len", &self.access_token.len())
            .field("refresh_token_present", &self.refresh_token.is_some())
            .field(
                "refresh_token_len",
                &self.refresh_token.as_ref().map_or(0, String::len),
            )
            .finish()
    }
}

/// A successful token exchange: HTTP status plus the redacted-safe payload.
#[derive(Debug)]
pub struct TokenExchangeOutcome {
    pub http_status: u16,
    pub token: TokenResponse,
}

/// Exchanges an authorization code for tokens using PKCE (no client secret).
pub async fn exchange_authorization_code(
    http: &Client,
    token_endpoint: &str,
    params: &TokenExchangeParams<'_>,
) -> Result<TokenExchangeOutcome> {
    tracing::debug!(
        endpoint = token_endpoint,
        "sending PKCE authorization_code token request"
    );
    let form = [
        ("grant_type", "authorization_code"),
        ("code", params.code),
        ("redirect_uri", params.redirect_uri),
        ("client_id", params.client_id),
        ("code_verifier", params.code_verifier),
    ];

    let response = http
        .post(token_endpoint)
        .form(&form)
        .send()
        .await
        .map_err(|source| Error::Http {
            endpoint: token_endpoint.to_owned(),
            source,
        })?;

    let status = response.status();
    let body = response.bytes().await.map_err(|source| Error::Http {
        endpoint: token_endpoint.to_owned(),
        source,
    })?;

    if !status.is_success() {
        tracing::debug!(
            endpoint = token_endpoint,
            status = status.as_u16(),
            "token endpoint rejected request"
        );
        return Err(Error::TokenEndpoint {
            endpoint: token_endpoint.to_owned(),
            status: status.as_u16(),
            body: String::from_utf8_lossy(&body).into_owned(),
        });
    }

    let token: TokenResponse =
        serde_json::from_slice(&body).map_err(|source| Error::TokenDecode {
            endpoint: token_endpoint.to_owned(),
            source,
        })?;

    tracing::debug!(
        endpoint = token_endpoint,
        status = status.as_u16(),
        expires_in = token.expires_in,
        access_token_len = token.access_token.len(),
        refresh_token_present = token.refresh_token.is_some(),
        "token exchange succeeded"
    );

    Ok(TokenExchangeOutcome {
        http_status: status.as_u16(),
        token,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, Method, StatusCode, header};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use url::Url;

    use super::*;

    #[test]
    fn scopes_are_exact_read_only_parity_set() {
        assert_eq!(
            SCOPES,
            &[
                "user-library-read",
                "playlist-read-private",
                "user-read-email",
                "user-read-private",
            ]
        );
    }

    #[test]
    fn authorize_url_has_expected_pkce_parameters_and_scopes() {
        let url = authorization_url(
            "client-123",
            "http://127.0.0.1:8888/callback",
            "state-xyz",
            "challenge-abc",
        );

        assert!(
            url.starts_with("https://accounts.spotify.com/authorize?"),
            "unexpected authorize URL: {url}"
        );
        let parsed = Url::parse(&url).unwrap();
        assert_eq!(parsed.path(), "/authorize");
        assert!(
            url.contains(
                "scope=user-library-read%20playlist-read-private%20user-read-email%20user-read-private"
            ),
            "scope encoding mismatch: {url}"
        );

        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        assert_eq!(pairs.len(), 7);
        assert!(pairs.contains(&("response_type".into(), "code".into())));
        assert!(pairs.contains(&("client_id".into(), "client-123".into())));
        assert!(pairs.contains(&(
            "redirect_uri".into(),
            "http://127.0.0.1:8888/callback".into()
        )));
        assert!(pairs.contains(&(
            "scope".into(),
            "user-library-read playlist-read-private user-read-email user-read-private".into()
        )));
        assert!(pairs.contains(&("state".into(), "state-xyz".into())));
        assert!(pairs.contains(&("code_challenge_method".into(), "S256".into())));
        assert!(pairs.contains(&("code_challenge".into(), "challenge-abc".into())));
        assert!(!pairs.iter().any(|(key, _)| key == "client_secret"));
    }

    #[test]
    fn token_exchange_params_debug_redacts_code_and_verifier() {
        let params = TokenExchangeParams {
            client_id: "client-123",
            code: "secret-code",
            redirect_uri: "http://127.0.0.1:8888/callback",
            code_verifier: "secret-verifier",
        };
        let debug = format!("{params:?}");
        assert!(!debug.contains("secret-code"));
        assert!(!debug.contains("secret-verifier"));
        assert!(debug.contains("code_len"));
        assert!(debug.contains("code_verifier_len"));
    }

    #[derive(Clone)]
    struct RecordedRequest {
        method: String,
        content_type: Option<String>,
        authorization: Option<String>,
        body: String,
    }

    type ServerState = (
        Arc<Mutex<Option<RecordedRequest>>>,
        StatusCode,
        &'static str,
    );

    async fn token_handler(
        State((recorded, status, response_body)): State<ServerState>,
        method: Method,
        headers: HeaderMap,
        body: Bytes,
    ) -> Response {
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let authorization = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        *recorded.lock().unwrap() = Some(RecordedRequest {
            method: method.to_string(),
            content_type,
            authorization,
            body: String::from_utf8_lossy(&body).into_owned(),
        });
        (
            status,
            [(header::CONTENT_TYPE, "application/json")],
            response_body,
        )
            .into_response()
    }

    async fn spawn_token_server(
        status: StatusCode,
        response_body: &'static str,
    ) -> (
        String,
        Arc<Mutex<Option<RecordedRequest>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(None));
        let state: ServerState = (recorded.clone(), status, response_body);
        let app = Router::new()
            .route("/token", post(token_handler))
            .with_state(state);
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}/token"), recorded, handle)
    }

    #[tokio::test]
    async fn exchange_posts_exact_pkce_form_without_client_secret() {
        const TOKEN_JSON: &str = r#"{
            "access_token": "test-access-token-value",
            "token_type": "Bearer",
            "expires_in": 3600,
            "refresh_token": "test-refresh-token-value",
            "scope": "user-library-read playlist-read-private user-read-email user-read-private"
        }"#;
        let (endpoint, recorded, handle) = spawn_token_server(StatusCode::OK, TOKEN_JSON).await;
        let http = Client::new();
        let params = TokenExchangeParams {
            client_id: "client-123",
            code: "auth-code-456",
            redirect_uri: "http://127.0.0.1:8888/callback",
            code_verifier: "verifier-789",
        };

        let outcome = exchange_authorization_code(&http, &endpoint, &params)
            .await
            .unwrap();
        handle.abort();

        assert_eq!(outcome.http_status, 200);
        assert_eq!(outcome.token.access_token, "test-access-token-value");
        assert_eq!(outcome.token.token_type, "Bearer");
        assert_eq!(outcome.token.expires_in, 3600);
        assert_eq!(
            outcome.token.refresh_token.as_deref(),
            Some("test-refresh-token-value")
        );
        assert_eq!(
            outcome.token.scope.as_deref(),
            Some("user-library-read playlist-read-private user-read-email user-read-private")
        );

        let debug = format!("{:?}", outcome.token);
        assert!(!debug.contains("test-access-token-value"));
        assert!(!debug.contains("test-refresh-token-value"));
        assert!(debug.contains("access_token_len"));
        assert!(debug.contains("refresh_token_present: true"));

        let recorded = recorded.lock().unwrap().take().unwrap();
        assert_eq!(recorded.method, "POST");
        assert!(recorded.authorization.is_none());
        assert!(
            recorded
                .content_type
                .as_deref()
                .unwrap_or_default()
                .starts_with("application/x-www-form-urlencoded")
        );

        let fields: Vec<(String, String)> = url::form_urlencoded::parse(recorded.body.as_bytes())
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        assert_eq!(
            fields,
            vec![
                ("grant_type".into(), "authorization_code".into()),
                ("code".into(), "auth-code-456".into()),
                (
                    "redirect_uri".into(),
                    "http://127.0.0.1:8888/callback".into()
                ),
                ("client_id".into(), "client-123".into()),
                ("code_verifier".into(), "verifier-789".into()),
            ]
        );
        assert!(!fields.iter().any(|(key, _)| key == "client_secret"));
        assert!(!recorded.body.contains("client_secret"));
    }

    #[tokio::test]
    async fn exchange_surfaces_token_endpoint_error_status_and_body() {
        let (endpoint, recorded, handle) = spawn_token_server(
            StatusCode::BAD_REQUEST,
            r#"{"error":"invalid_grant","error_description":"Invalid authorization code"}"#,
        )
        .await;
        let http = Client::new();
        let params = TokenExchangeParams {
            client_id: "client-123",
            code: "auth-code-456",
            redirect_uri: "http://127.0.0.1:8888/callback",
            code_verifier: "verifier-789",
        };

        let error = exchange_authorization_code(&http, &endpoint, &params)
            .await
            .unwrap_err();
        handle.abort();

        match error {
            Error::TokenEndpoint {
                endpoint: error_endpoint,
                status,
                body,
            } => {
                assert_eq!(error_endpoint, endpoint);
                assert_eq!(status, 400);
                assert!(body.contains("invalid_grant"));
                assert!(body.contains("Invalid authorization code"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(recorded.lock().unwrap().is_some());
    }
}
