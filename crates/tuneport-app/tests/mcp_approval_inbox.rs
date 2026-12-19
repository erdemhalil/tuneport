//! M5 deferred acceptance check, automated: a real `rmcp` streamable-HTTP
//! client calls `queue_downloads` with six items against the app's own
//! loopback MCP server; the app's background task must surface all six as
//! `PendingApproval` / `Initiator::Agent` with the proposal note in the UI
//! approval inbox (rendered by the headless Rune tree), with no approval or
//! rejection tool exposed to the agent.
//!
//! No external network: the managed-binaries directory is pre-seeded with
//! dummy files so `Youtube::with_auto_binaries` reuses them without
//! downloading, and the test never triggers a search or download. Only the
//! app's loopback MCP port and temp SQLite/music paths are used.

use std::time::{Duration, Instant};

use rmcp::ServiceExt as _;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rune::{Env, Runtime};
use serde_json::{Value, json};
use tuneport_app::backend::BackendPaths;
use tuneport_app::state::{AppState, ToastTone, YoutubeUiState};
use tuneport_core::{ApprovalReason, Config, Initiator, JobState, ProposalOutcome};

const DT: f64 = 1.0 / 60.0;
const SIZE: (f32, f32) = (1280.0, 800.0);
const MCP_NOTE: &str = "Six tracks matched from MCP; please review the batch.";

fn tool_json(result: &rmcp::model::CallToolResult) -> Value {
    if let Some(value) = &result.structured_content {
        return value.clone();
    }
    let text = result
        .content
        .first()
        .and_then(|block| block.as_text())
        .map(|text| text.text.as_str())
        .expect("tool result text");
    serde_json::from_str(text).expect("tool result JSON")
}

#[test]
fn mcp_six_item_agent_batch_appears_in_the_ui_approval_inbox() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let paths = BackendPaths::for_test_root(root);

    // Dummy managed binaries: auto-install sees both files and skips network.
    std::fs::create_dir_all(&paths.binaries_dir).expect("binaries dir");
    for name in ["yt-dlp", "yt-dlp.exe", "ffmpeg", "ffmpeg.exe"] {
        std::fs::write(paths.binaries_dir.join(name), b"dummy test binary").expect("dummy binary");
    }

    let music_dir = root.join("music");
    let config = Config {
        music_dir: music_dir.clone(),
        mcp_port: 0,
        ..Config::default()
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("tuneport-mcp-inbox")
        .build()
        .expect("tokio runtime");
    runtime
        .block_on(config.save_to_path(&paths.config_path))
        .expect("save test config");
    let guard = runtime.enter();
    let started = Instant::now();

    let app = tuneport_app::build_app_with_paths(paths.clone());
    let mut rt: Runtime<AppState> = app.headless_runtime_with_on_ready(SIZE, Env::new(true, 1.0));
    rt.frame(0.0);
    rt.frame(DT);

    // Wait for the app's real background service to bind the loopback MCP
    // endpoint and finish its (offline, dummy-binary) YouTube setup.
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        rt.frame(DT);
        if rt.state.mcp.endpoint.is_some() && matches!(rt.state.youtube, YoutubeUiState::Ready(_)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let endpoint = rt.state.mcp.endpoint.clone().unwrap_or_else(|| {
        panic!(
            "MCP endpoint never became ready; toast={:?}",
            rt.state.toast
        )
    });
    assert!(
        endpoint.starts_with("http://127.0.0.1:"),
        "MCP endpoint must be loopback: {endpoint}"
    );
    let (config_tx, config_rx) = std::sync::mpsc::channel();
    let config_path = paths.config_path.clone();
    runtime.spawn(async move {
        let result = Config::load_from_path(&config_path)
            .await
            .map(|c| c.mcp_port);
        let _ = config_tx.send(result);
    });
    let persisted_port = loop {
        rt.frame(DT);
        if let Ok(result) = config_rx.try_recv() {
            break result.expect("reload config");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_ne!(persisted_port, 0, "auto-assigned MCP port is persisted");
    println!("MCP endpoint ready on loopback: {endpoint} (persisted mcp_port={persisted_port})");

    // Real rmcp client in the app runtime calls queue_downloads with 6 items.
    let items: Vec<Value> = (0..6)
        .map(|index| {
            json!({
                "video_id": format!("McpCheck00{}", index + 1),
                "track_name": format!("Agent Pick {}", index + 1),
                "artist_name": "Mira Vale",
                "all_artists": ["Mira Vale"],
                "use_artist_in_filename": true,
                "confidence": 90
            })
        })
        .collect();
    let arguments = json!({ "items": items, "note": MCP_NOTE });
    let (done_tx, done_rx) = std::sync::mpsc::channel::<Result<Vec<ProposalOutcome>, String>>();
    let endpoint_for_task = endpoint.clone();
    runtime.spawn(async move {
        let result = async {
            let transport = StreamableHttpClientTransport::from_config(
                StreamableHttpClientTransportConfig::with_uri(endpoint_for_task),
            );
            let client = ().serve(transport).await.map_err(|error| error.to_string())?;
            let tools = client
                .list_all_tools()
                .await
                .map_err(|error| error.to_string())?;
            let tool_names: Vec<String> = tools.iter().map(|tool| tool.name.to_string()).collect();
            assert_eq!(
                tool_names.len(),
                7,
                "exactly seven MCP tools exposed: {tool_names:?}"
            );
            assert!(
                !tool_names
                    .iter()
                    .any(|name| name.contains("approve") || name.contains("reject")),
                "no approval/rejection tool may exist: {tool_names:?}"
            );
            let params = CallToolRequestParams::new("queue_downloads")
                .with_arguments(arguments.as_object().cloned().unwrap_or_default());
            let response = client
                .call_tool(params)
                .await
                .map_err(|error| error.to_string())?;
            if response.is_error == Some(true) {
                return Err(format!(
                    "queue_downloads tool error: {:?}",
                    response.content
                ));
            }
            let value = tool_json(&response);
            let outcomes: Vec<ProposalOutcome> = serde_json::from_value(
                value
                    .get("outcomes")
                    .cloned()
                    .ok_or_else(|| format!("missing outcomes in response: {value}"))?,
            )
            .map_err(|error| error.to_string())?;
            let _ = client.cancel().await;
            Ok(outcomes)
        }
        .await;
        let _ = done_tx.send(result);
    });

    // Pump Rune frames while the backend polls the queue: the 6 externally
    // proposed jobs must land in UI state as PendingApproval with Agent+note.
    let mut outcomes: Option<Vec<ProposalOutcome>> = None;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        rt.frame(DT);
        if outcomes.is_none()
            && let Ok(result) = done_rx.try_recv()
        {
            outcomes = Some(result.unwrap_or_else(|error| panic!("MCP call failed: {error}")));
        }
        if outcomes.is_some() && rt.state.pending_approvals() == 6 && rt.state.jobs.len() == 6 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let outcomes = outcomes.expect("real rmcp client call did not finish");
    assert_eq!(outcomes.len(), 6);
    assert!(outcomes.iter().all(|outcome| matches!(
        outcome,
        ProposalOutcome::PendingApproval {
            reason: ApprovalReason::BatchOverLimit,
            ..
        }
    )));

    // Let one more frame drain any trailing events and confirm the UI state.
    rt.frame(DT);
    assert_eq!(rt.state.jobs.len(), 6, "six jobs visible in UI state");
    assert_eq!(rt.state.pending_approvals(), 6, "approval inbox shows six");
    for job in &rt.state.jobs {
        assert!(matches!(job.state, JobState::PendingApproval));
        assert_eq!(job.requested_by, Initiator::Agent);
        assert_eq!(job.note.as_deref(), Some(MCP_NOTE));
        assert_eq!(job.approval_reason, Some(ApprovalReason::BatchOverLimit));
    }
    assert!(
        !matches!(
            rt.state.toast,
            Some(tuneport_app::state::Toast {
                tone: ToastTone::Error,
                ..
            })
        ),
        "unexpected error toast while observing the inbox: {:?}",
        rt.state.toast
    );

    // The persistent approval badge is visible from the current screen
    // (Library), before navigating to the Jobs panel.
    let library_json = rt.accessibility_json().to_string();
    assert_eq!(
        library_json.matches("approvals-badge").count().min(1),
        1,
        "persistent approval badge visible from Library"
    );

    // Navigate to the Jobs panel (scripted click) and confirm the inbox row
    // rendering: human-only Approve/Reject, initiator, reason, and note.
    rt.click("nav-jobs");
    rt.frame(DT);
    rt.frame(DT);
    let tree = rt.accessibility_json();
    let json = tree.to_string();
    assert_eq!(
        json.matches("approve-approval-").count().min(6),
        6,
        "six Approve buttons rendered"
    );
    assert_eq!(json.matches("reject-approval-").count().min(6), 6);
    assert!(
        json.contains("Agent"),
        "agent initiator rendered in the inbox"
    );
    assert!(json.contains("Batch over limit"), "gate reason rendered");
    assert!(
        json.contains(MCP_NOTE) || json.contains("Six tracks matched from MCP"),
        "proposal note rendered in the inbox"
    );
    assert!(
        rt.find("approve-approval-0").is_some(),
        "human-only Approve control is present in the UI"
    );

    println!(
        "M5 inbox check PASSED in {:.2}s: endpoint={endpoint}; outcomes=6 PendingApproval(BatchOverLimit); UI jobs=6 Agent note={MCP_NOTE:?}; approve/reject buttons present; no approval tools exposed",
        started.elapsed().as_secs_f64()
    );

    drop(rt);
    drop(guard);
    runtime.shutdown_timeout(Duration::from_millis(500));
}
