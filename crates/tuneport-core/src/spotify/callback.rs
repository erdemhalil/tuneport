use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use url::Url;

use crate::error::{Error, Result};

const MAX_REQUEST_HEAD_BYTES: usize = 16 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(5);

const SUCCESS_PAGE: &str = "<!doctype html><title>Tuneport</title><p>Spotify authorization received. You can close this tab and return to Tuneport.</p>";
const FAILURE_PAGE: &str = "<!doctype html><title>Tuneport</title><p>Spotify authorization failed. You can close this tab and return to Tuneport.</p>";

/// One-shot loopback redirect listener for the OAuth authorization callback.
pub struct LoopbackCallback {
    listener: TcpListener,
    redirect_uri: String,
    callback_path: String,
    expected_state: String,
}

impl LoopbackCallback {
    /// Binds to a registered loopback redirect URI and preserves it
    /// verbatim for the authorize and token requests.
    ///
    /// The URI must be `http://127.0.0.1:{port}{path}` with an explicit
    /// non-zero port, no query, and no fragment. The default is
    /// [`crate::spotify::DEFAULT_REDIRECT_URI`].
    pub async fn bind_redirect_uri(redirect_uri: &str, expected_state: String) -> Result<Self> {
        let (port, callback_path) = parse_loopback_redirect_uri(redirect_uri)?;
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|source| Error::Bind { port, source })?;
        tracing::debug!(redirect_uri, "bound loopback callback listener");
        Ok(Self {
            listener,
            redirect_uri: redirect_uri.to_owned(),
            callback_path,
            expected_state,
        })
    }

    /// The exact redirect URI to send to Spotify.
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Waits for the single redirect callback, validates `state`, and returns
    /// the authorization code.
    pub async fn wait_for_code(self) -> Result<String> {
        loop {
            let (mut stream, _) = self.listener.accept().await?;
            let head = match timeout(READ_TIMEOUT, read_request_head(&mut stream)).await {
                Ok(Ok(head)) => head,
                Ok(Err(_)) | Err(_) => continue,
            };

            let Some(request_line) = head.lines().next() else {
                continue;
            };
            let mut parts = request_line.split_whitespace();
            let (Some(method), Some(target), Some(_version)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };

            let (path, query) = match target.split_once('?') {
                Some((path, query)) => (path, Some(query)),
                None => (target, None),
            };

            if path != self.callback_path {
                let _ = write_http_response(&mut stream, "404 Not Found", "not found").await;
                continue;
            }

            if method != "GET" {
                let _ = write_http_response(
                    &mut stream,
                    "405 Method Not Allowed",
                    "method not allowed",
                )
                .await;
                return Err(Error::MalformedCallback(format!(
                    "expected GET for callback, got {method}"
                )));
            }

            let outcome = parse_callback_query(query, &self.expected_state);
            match outcome {
                Ok(code) => {
                    let _ = write_http_response(&mut stream, "200 OK", SUCCESS_PAGE).await;
                    return Ok(code);
                }
                Err(error) => {
                    let _ = write_http_response(&mut stream, "400 Bad Request", FAILURE_PAGE).await;
                    return Err(error);
                }
            }
        }
    }
}

fn parse_loopback_redirect_uri(redirect_uri: &str) -> Result<(u16, String)> {
    let invalid = |reason: &str| Error::InvalidRedirectUri {
        uri: redirect_uri.to_owned(),
        reason: reason.to_owned(),
    };
    let parsed = Url::parse(redirect_uri).map_err(|error| Error::InvalidRedirectUri {
        uri: redirect_uri.to_owned(),
        reason: error.to_string(),
    })?;
    if parsed.scheme() != "http" {
        return Err(invalid("scheme must be http"));
    }
    if parsed.host_str() != Some("127.0.0.1") {
        return Err(invalid("host must be 127.0.0.1"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid("must not contain credentials"));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(invalid("must not contain a query or fragment"));
    }
    let port = parsed
        .port()
        .ok_or_else(|| invalid("must include an explicit port"))?;
    if port == 0 {
        return Err(invalid("port must be non-zero"));
    }
    let path = parsed.path();
    if path.is_empty() {
        return Err(invalid("must include a path"));
    }
    Ok((port, path.to_owned()))
}

fn parse_callback_query(query: Option<&str>, expected_state: &str) -> Result<String> {
    let mut code: Option<String> = None;
    let mut state: Option<String> = None;
    let mut error: Option<String> = None;
    let mut error_description: Option<String> = None;

    for (key, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "code" => code = Some(value.into_owned()),
            "state" => state = Some(value.into_owned()),
            "error" => error = Some(value.into_owned()),
            "error_description" => error_description = Some(value.into_owned()),
            _ => {}
        }
    }

    match state.as_deref() {
        Some(returned) if constant_time_eq(returned.as_bytes(), expected_state.as_bytes()) => {}
        _ => return Err(Error::StateMismatch),
    }

    if let Some(error) = error {
        return Err(Error::AuthorizationFailed {
            error,
            description: error_description,
        });
    }

    match code {
        Some(code) if !code.is_empty() => Ok(code),
        _ => Err(Error::MissingCode),
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right) {
        difference |= a ^ b;
    }
    difference == 0
}

async fn read_request_head(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
        if buffer.len() > MAX_REQUEST_HEAD_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "callback request head too large",
            ));
        }
    }
    String::from_utf8(buffer)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    body: &str,
) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    use super::*;

    #[test]
    fn parses_matching_state_and_code() {
        let code = parse_callback_query(Some("code=abc123&state=expected"), "expected").unwrap();
        assert_eq!(code, "abc123");
    }

    #[test]
    fn percent_encoded_code_is_decoded() {
        let code =
            parse_callback_query(Some("code=AQD-abc_123&state=expected"), "expected").unwrap();
        assert_eq!(code, "AQD-abc_123");
    }

    #[test]
    fn rejects_state_mismatch() {
        let error = parse_callback_query(Some("code=abc123&state=wrong"), "expected").unwrap_err();
        assert!(matches!(error, Error::StateMismatch));
    }

    #[test]
    fn rejects_missing_state() {
        let error = parse_callback_query(Some("code=abc123"), "expected").unwrap_err();
        assert!(matches!(error, Error::StateMismatch));
    }

    #[test]
    fn surfaces_authorization_error_with_validation() {
        let error = parse_callback_query(
            Some("error=access_denied&error_description=User%20denied&state=expected"),
            "expected",
        )
        .unwrap_err();
        match error {
            Error::AuthorizationFailed { error, description } => {
                assert_eq!(error, "access_denied");
                assert_eq!(description.as_deref(), Some("User denied"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn validates_state_before_authorization_error() {
        let error =
            parse_callback_query(Some("error=access_denied&state=wrong"), "expected").unwrap_err();
        assert!(matches!(error, Error::StateMismatch));
    }

    #[test]
    fn rejects_missing_or_empty_code() {
        assert!(matches!(
            parse_callback_query(Some("state=expected"), "expected").unwrap_err(),
            Error::MissingCode
        ));
        assert!(matches!(
            parse_callback_query(Some("code=&state=expected"), "expected").unwrap_err(),
            Error::MissingCode
        ));
        assert!(matches!(
            parse_callback_query(None, "expected").unwrap_err(),
            Error::StateMismatch
        ));
    }

    #[test]
    fn validates_redirect_uri_shapes() {
        assert_eq!(
            crate::spotify::DEFAULT_REDIRECT_URI,
            "http://127.0.0.1:8765/callback"
        );
        assert_eq!(
            parse_loopback_redirect_uri(crate::spotify::DEFAULT_REDIRECT_URI).unwrap(),
            (8765, "/callback".to_owned())
        );
        assert_eq!(
            parse_loopback_redirect_uri("http://127.0.0.1:8888/callback").unwrap(),
            (8888, "/callback".to_owned())
        );
        assert_eq!(
            parse_loopback_redirect_uri("http://127.0.0.1:8888/cb/custom").unwrap(),
            (8888, "/cb/custom".to_owned())
        );
        for bad in [
            "https://127.0.0.1:8888/callback",
            "http://localhost:8888/callback",
            "http://127.0.0.1/callback",
            "http://127.0.0.1:0/callback",
            "http://127.0.0.1:8888/callback?x=1",
            "http://127.0.0.1:8888/callback#frag",
            "http://user@127.0.0.1:8888/callback",
            "not a url",
        ] {
            let error = parse_loopback_redirect_uri(bad).unwrap_err();
            assert!(
                matches!(error, Error::InvalidRedirectUri { .. }),
                "expected invalid redirect URI for {bad}, got {error:?}"
            );
        }
    }

    fn free_loopback_port() -> u16 {
        let probe = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        probe.local_addr().unwrap().port()
    }

    async fn bind_test_callback(expected_state: &str) -> (LoopbackCallback, u16) {
        let port = free_loopback_port();
        let redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let callback =
            LoopbackCallback::bind_redirect_uri(&redirect_uri, expected_state.to_owned())
                .await
                .unwrap();
        assert_eq!(callback.redirect_uri(), redirect_uri);
        (callback, port)
    }

    #[tokio::test]
    async fn loopback_listener_returns_code_over_real_http() {
        let (callback, port) = bind_test_callback("expected-state").await;
        let addr = format!("127.0.0.1:{port}");
        let wait = tokio::spawn(callback.wait_for_code());

        let mut stream = TcpStream::connect(&addr).await.unwrap();
        stream
            .write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut not_found = String::new();
        stream.read_to_string(&mut not_found).await.unwrap();
        assert!(not_found.starts_with("HTTP/1.1 404 Not Found"));

        let mut stream = TcpStream::connect(&addr).await.unwrap();
        stream
            .write_all(
                b"GET /callback?code=abc123&state=expected-state HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(!response.contains("abc123"));
        assert_eq!(wait.await.unwrap().unwrap(), "abc123");
    }

    #[tokio::test]
    async fn loopback_listener_accepts_exact_registered_redirect_uri() {
        let port = free_loopback_port();
        let redirect_uri = format!("http://127.0.0.1:{port}/custom/callback");
        let callback =
            LoopbackCallback::bind_redirect_uri(&redirect_uri, "expected-state".to_owned())
                .await
                .unwrap();
        assert_eq!(callback.redirect_uri(), redirect_uri);
        let wait = tokio::spawn(callback.wait_for_code());

        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream
            .write_all(
                b"GET /custom/callback?code=registered123&state=expected-state HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(wait.await.unwrap().unwrap(), "registered123");
    }

    #[tokio::test]
    async fn loopback_listener_rejects_state_mismatch_over_real_http() {
        let (callback, port) = bind_test_callback("expected-state").await;
        let addr = format!("127.0.0.1:{port}");
        let wait = tokio::spawn(callback.wait_for_code());

        let mut stream = TcpStream::connect(&addr).await.unwrap();
        stream
            .write_all(
                b"GET /callback?code=abc123&state=wrong-state HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 400 Bad Request"));
        let error = wait.await.unwrap().unwrap_err();
        assert!(matches!(error, Error::StateMismatch));
    }
}
