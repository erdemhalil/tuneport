//! Shared test fixtures: temp Spotify stub server, scripted YouTube searcher,
//! queue/context builders, and an rmcp client wrapper.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::Response;
use axum::routing::any;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt};
use tokio::task::JoinHandle;
use tuneport_core::spotify::{
    DEFAULT_REDIRECT_URI, SpotifyClient, SpotifyClientConfig, TokenStore,
};
use tuneport_core::youtube::SearchResult;
use tuneport_core::{Queue, QueueConfig, QueueFacade, Store};

use crate::config::{LiveConfig, McpConfig};
use crate::server::{TuneportMcp, VideoSearch};

pub(crate) const TEST_CLIENT_ID: &str = "test-client-id";
pub(crate) const TEST_REFRESH_TOKEN: &str = "test-refresh-token-secret";

/// Scripted JSON response served by the local Spotify stub.
#[derive(Clone, Debug)]
pub(crate) struct ScriptedResponse {
    pub(crate) status: u16,
    pub(crate) body: String,
}

impl ScriptedResponse {
    pub(crate) fn json(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
        }
    }
}

/// One request recorded by the local Spotify stub.
#[derive(Clone, Debug)]
pub(crate) struct RecordedRequest {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) body: String,
}

#[derive(Clone)]
struct StubState {
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    responses: Arc<Mutex<VecDeque<ScriptedResponse>>>,
}

/// Local axum server replaying recorded-shape Spotify responses (real HTTP).
pub(crate) struct SpotifyStub {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    task: JoinHandle<()>,
}

impl SpotifyStub {
    pub(crate) async fn start(responses: Vec<ScriptedResponse>) -> Self {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let state = StubState {
            requests: Arc::clone(&requests),
            responses: Arc::new(Mutex::new(responses.into())),
        };
        let app = Router::new()
            .route("/{*path}", any(handler))
            .with_state(state);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: format!("http://{addr}"),
            requests,
            task,
        }
    }

    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    pub(crate) fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

impl Drop for SpotifyStub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn handler(
    State(state): State<StubState>,
    method: Method,
    uri: Uri,
    _headers: HeaderMap,
    body: Bytes,
) -> Response {
    state
        .requests
        .lock()
        .expect("requests lock")
        .push(RecordedRequest {
            method: method.to_string(),
            path: uri
                .path_and_query()
                .map(|value| value.as_str().to_owned())
                .unwrap_or_default(),
            body: String::from_utf8_lossy(&body).into_owned(),
        });
    let scripted = state
        .responses
        .lock()
        .expect("responses lock")
        .pop_front()
        .unwrap_or_else(|| ScriptedResponse::json(500, r#"{"error":"no scripted response"}"#));
    Response::builder()
        .status(StatusCode::from_u16(scripted.status).expect("valid status"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(scripted.body))
        .expect("response")
}

pub(crate) fn token_response(access_token: &str) -> ScriptedResponse {
    ScriptedResponse::json(
        200,
        format!(r#"{{"access_token":"{access_token}","token_type":"Bearer","expires_in":3600}}"#),
    )
}

pub(crate) fn token_response_with_rotation(
    access_token: &str,
    refresh_token: &str,
) -> ScriptedResponse {
    ScriptedResponse::json(
        200,
        format!(
            r#"{{"access_token":"{access_token}","token_type":"Bearer","expires_in":3600,"refresh_token":"{refresh_token}"}}"#
        ),
    )
}

/// Builds a real `SpotifyClient` from a saved token, pointed at the local stub.
pub(crate) async fn spotify_client(
    stub: &SpotifyStub,
    token_dir: &std::path::Path,
) -> SpotifyClient {
    let config = SpotifyClientConfig {
        client_id: TEST_CLIENT_ID.to_owned(),
        redirect_uri: DEFAULT_REDIRECT_URI.to_owned(),
        token_endpoint: stub.url("/token"),
        api_base_url: stub.base_url.clone(),
        token_file: token_dir.join("tuneport").join("spotify_token.json"),
    };
    TokenStore::at(&config.token_file)
        .save_refresh_token(TEST_REFRESH_TOKEN)
        .await
        .expect("save test refresh token");
    SpotifyClient::from_saved_token(config)
        .await
        .expect("load spotify client from saved token")
}

/// Recorded-result YouTube search seam: records each query/limit and returns
/// the first `limit` fixture results (matching the real client's contract).
pub(crate) struct FixtureSearch {
    pub(crate) queries: Mutex<Vec<(String, usize)>>,
    results: Vec<SearchResult>,
}

impl FixtureSearch {
    pub(crate) fn new(results: Vec<SearchResult>) -> Self {
        Self {
            queries: Mutex::new(Vec::new()),
            results,
        }
    }

    pub(crate) fn queries(&self) -> Vec<(String, usize)> {
        self.queries.lock().expect("queries lock").clone()
    }
}

impl VideoSearch for FixtureSearch {
    fn search<'a>(
        &'a self,
        query: &'a str,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = tuneport_core::Result<Vec<SearchResult>>> + Send + 'a>> {
        self.queries
            .lock()
            .expect("queries lock")
            .push((query.to_owned(), limit));
        let results: Vec<SearchResult> = self.results.iter().take(limit).cloned().collect();
        Box::pin(async move { Ok(results) })
    }
}

/// One isolated core queue + store (+ temp directory) for a test server.
pub(crate) struct TestBackend {
    pub(crate) temp: tempfile::TempDir,
    pub(crate) queue: Queue,
    pub(crate) facade: QueueFacade,
    pub(crate) queue_config: QueueConfig,
    pub(crate) config: LiveConfig,
}

impl TestBackend {
    pub(crate) fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let music_dir = temp.path().join("music");
        let queue_config = QueueConfig::with_music_dir(&music_dir);
        let db_path = temp.path().join("tuneport.db");
        let store = Store::open(&db_path).expect("open store");
        let queue = Queue::open(store, queue_config.clone()).expect("open queue");
        let facade = queue.facade();
        let config = LiveConfig::new(McpConfig::from_queue_config(
            &queue_config,
            tuneport_core::DEFAULT_MATCH_QUERY_SUFFIX,
        ));
        Self {
            temp,
            queue,
            facade,
            queue_config,
            config,
        }
    }

    pub(crate) fn db_path(&self) -> std::path::PathBuf {
        self.temp.path().join("tuneport.db")
    }
}

/// Connect to the test server and return an rmcp client.
pub(crate) async fn connect_client(
    context: &TuneportMcp,
) -> (crate::BoundMcpServer, RunningService<RoleClient, ()>) {
    let server = context.start(0).await.expect("start MCP server");
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(server.endpoint_url().to_owned()),
    );
    let client = ().serve(transport).await.expect("rmcp client initialize");
    (server, client)
}

/// Calls a tool and returns the raw rmcp result.
pub(crate) async fn call_tool(
    client: &RunningService<RoleClient, ()>,
    name: &str,
    arguments: serde_json::Value,
) -> CallToolResult {
    let params = CallToolRequestParams::new(name.to_owned())
        .with_arguments(arguments.as_object().cloned().unwrap_or_default());
    client.call_tool(params).await.expect("tool call")
}

/// Full offline server harness: real rmcp client over HTTP, local Spotify
/// stub (recorded-shape JSON over real HTTP), recorded YouTube fixture seam,
/// and a temp core queue/store.
pub(crate) struct FullHarness {
    pub(crate) backend: TestBackend,
    pub(crate) stub: SpotifyStub,
    pub(crate) token_dir: tempfile::TempDir,
    pub(crate) fixture: Arc<FixtureSearch>,
    pub(crate) server: crate::BoundMcpServer,
    pub(crate) client: RunningService<RoleClient, ()>,
}

impl FullHarness {
    pub(crate) async fn start(
        spotify_responses: Vec<ScriptedResponse>,
        youtube_results: Vec<SearchResult>,
    ) -> Self {
        let stub = SpotifyStub::start(spotify_responses).await;
        let token_dir = tempfile::tempdir().expect("token dir");
        let spotify = spotify_client(&stub, token_dir.path()).await;
        let backend = TestBackend::new();
        let fixture = Arc::new(FixtureSearch::new(youtube_results));
        let context = TuneportMcp::new(backend.facade.clone(), backend.config.clone());
        context.set_spotify(Arc::new(spotify));
        context.set_youtube_searcher(fixture.clone());
        let (server, client) = connect_client(&context).await;
        Self {
            backend,
            stub,
            token_dir,
            fixture,
            server,
            client,
        }
    }

    pub(crate) async fn shutdown(self) {
        let _ = self.client.cancel().await;
        self.server.shutdown().await;
    }
}

/// Extracts the JSON payload from a successful tool result (structured
/// content when present, otherwise the first text block).
pub(crate) fn tool_json(result: &CallToolResult) -> serde_json::Value {
    assert_ne!(
        result.is_error,
        Some(true),
        "tool returned error: {result:?}"
    );
    if let Some(value) = &result.structured_content {
        return value.clone();
    }
    let text = result
        .content
        .first()
        .and_then(|block| block.as_text())
        .map(|text| text.text.as_str())
        .expect("tool result has text content");
    serde_json::from_str(text).expect("tool text content is JSON")
}

/// Extracts the error text from an MCP tool error result.
pub(crate) fn tool_error_text(result: &CallToolResult) -> String {
    assert_eq!(
        result.is_error,
        Some(true),
        "expected tool error: {result:?}"
    );
    result
        .content
        .iter()
        .filter_map(|block| block.as_text())
        .map(|text| text.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The recorded YouTube results used by the offline contract test.
pub(crate) fn fixture_search_results() -> Vec<SearchResult> {
    vec![
        SearchResult {
            video_id: "vid00000001".to_owned(),
            title: "Song (Explicit)".to_owned(),
            channel: Some("Artist - Topic".to_owned()),
            duration_secs: Some(180),
            thumbnail: Some("https://i.ytimg.com/vi/vid00000001/hqdefault.jpg".to_owned()),
            url: "https://www.youtube.com/watch?v=vid00000001".to_owned(),
        },
        SearchResult {
            video_id: "vid00000002".to_owned(),
            title: "Song (Clean)".to_owned(),
            channel: Some("Clean Radio".to_owned()),
            duration_secs: Some(181),
            thumbnail: None,
            url: "https://www.youtube.com/watch?v=vid00000002".to_owned(),
        },
        SearchResult {
            video_id: "vid00000003".to_owned(),
            title: "Song live".to_owned(),
            channel: None,
            duration_secs: None,
            thumbnail: None,
            url: "https://www.youtube.com/watch?v=vid00000003".to_owned(),
        },
        SearchResult {
            video_id: "vid00000004".to_owned(),
            title: "Song far away".to_owned(),
            channel: Some("Other Channel".to_owned()),
            duration_secs: Some(400),
            thumbnail: None,
            url: "https://www.youtube.com/watch?v=vid00000004".to_owned(),
        },
    ]
}
