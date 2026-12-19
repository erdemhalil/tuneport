//! Gate interplay, live limits, loopback binding, unavailable-client errors,
//! and boundary secret-sanitization tests.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use rmcp::ServiceExt;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rusqlite::Connection;
use serde_json::{Value, json};
use tuneport_core::model::{
    ApprovalReason, DownloadJob, Initiator, JobFilter, JobState, ProposalOutcome,
};
use tuneport_core::spotify::{
    DEFAULT_REDIRECT_URI, SpotifyClient, SpotifyClientConfig, TokenStore,
};

use super::helpers::{
    FullHarness, SpotifyStub, TEST_CLIENT_ID, TEST_REFRESH_TOKEN, TestBackend, call_tool,
    connect_client, fixture_search_results, token_response_with_rotation, tool_error_text,
    tool_json,
};
use crate::error::Error;
use crate::server::TuneportMcp;

async fn call_json(harness: &FullHarness, tool: &str, arguments: Value) -> Value {
    tool_json(&call_tool(&harness.client, tool, arguments).await)
}

fn agent_items(count: usize) -> Vec<Value> {
    (0..count)
        .map(|index| {
            json!({
                "video_id": format!("agntVid{:04}", index + 1),
                "track_name": format!("Agent Song {}", index + 1),
                "artist_name": "Agent Artist",
                "all_artists": ["Agent Artist"],
                "use_artist_in_filename": true,
                "confidence": 90
            })
        })
        .collect()
}

#[tokio::test]
async fn queue_downloads_six_items_all_pending_approval_with_agent_audit_rows() {
    let harness = FullHarness::start(Vec::new(), fixture_search_results()).await;

    let response = call_json(
        &harness,
        "queue_downloads",
        json!({"items": agent_items(6), "note": "agent batch of six"}),
    )
    .await;
    let outcomes: Vec<ProposalOutcome> =
        serde_json::from_value(response["outcomes"].clone()).expect("outcomes");
    assert_eq!(outcomes.len(), 6);

    let mut job_ids = Vec::new();
    for outcome in &outcomes {
        match outcome {
            ProposalOutcome::PendingApproval { job_id, reason } => {
                assert_eq!(
                    *reason,
                    ApprovalReason::BatchOverLimit,
                    "6-item agent batch must be PendingApproval/BatchOverLimit"
                );
                job_ids.push(job_id.clone());
            }
            other => panic!("expected PendingApproval/BatchOverLimit, got {other:?}"),
        }
        // The outcome response must explain the reason to the agent.
        let outcome_json = serde_json::to_value(outcome).expect("serialize outcome");
        assert_eq!(outcome_json["outcome"], "pending_approval");
        assert_eq!(outcome_json["reason"], "batch_over_limit");
    }
    assert_eq!(
        response["outcomes"]
            .as_array()
            .expect("outcomes array")
            .iter()
            .filter(|outcome| outcome["outcome"] == "pending_approval"
                && outcome["reason"] == "batch_over_limit")
            .count(),
        6
    );

    // Verify the persisted rows and audit log directly through SQLite.
    let conn = Connection::open(harness.backend.db_path()).expect("open test db");
    for job_id in &job_ids {
        let (requested_by, state, reason): (String, String, Option<String>) = conn
            .query_row(
                "SELECT requested_by, state, reason FROM jobs WHERE id = ?1",
                [job_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("load job row");
        assert_eq!(requested_by, "agent");
        assert_eq!(state, "pending_approval");
        assert_eq!(reason.as_deref(), Some("batch_over_limit"));

        let mut statement = conn
            .prepare("SELECT actor, action, detail FROM audit WHERE job_id = ?1 ORDER BY rowid")
            .expect("prepare audit query");
        let rows: Vec<(String, String, String)> = statement
            .query_map([job_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .expect("query audit")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect audit");

        let actions: Vec<&str> = rows.iter().map(|(_, action, _)| action.as_str()).collect();
        for action in [
            "created",
            "gate_confinement",
            "gate_dedupe",
            "gate_confidence_floor",
            "gate_batch_limit",
            "pending_approval",
        ] {
            assert!(
                actions.contains(&action),
                "missing audit action {action}: {actions:?}"
            );
        }
        for (actor, action, detail) in &rows {
            assert_eq!(actor, "agent", "audit row {action} actor must be agent");
            let detail: Value = serde_json::from_str(detail).expect("audit detail JSON");
            match action.as_str() {
                "created" => {
                    assert_eq!(detail["initiator"], "agent");
                    assert_eq!(detail["note"], "agent batch of six");
                    assert_eq!(detail["batch_size"], 6);
                    assert_eq!(detail["confidence"], 90);
                }
                "gate_batch_limit" => {
                    assert_eq!(detail["batch_size"], 6);
                    assert_eq!(detail["max_auto_batch"], 5);
                    assert_eq!(detail["passed"], false);
                }
                "pending_approval" => {
                    assert_eq!(detail["reason"], "batch_over_limit");
                    assert_eq!(detail["to_state"], "pending_approval");
                }
                _ => {}
            }
        }
    }
    let non_agent_rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit WHERE actor != 'agent'",
            [],
            |row| row.get(0),
        )
        .expect("count non-agent audit rows");
    assert_eq!(non_agent_rows, 0);

    // Core query facade sees the same six pending jobs with Initiator::Agent.
    let agent_jobs = harness
        .backend
        .facade
        .list(JobFilter::Initiator(Initiator::Agent))
        .expect("list agent jobs");
    assert_eq!(agent_jobs.len(), 6);
    assert!(
        agent_jobs
            .iter()
            .all(|job| matches!(job.state, JobState::PendingApproval))
    );

    // UI/data visibility via job_status and queue_depth via get_limits.
    let jobs: Vec<DownloadJob> =
        serde_json::from_value(call_json(&harness, "job_status", json!({"all": true})).await)
            .expect("all jobs");
    assert_eq!(jobs.len(), 6);
    for job in &jobs {
        assert_eq!(job.requested_by, Initiator::Agent);
        assert!(matches!(job.state, JobState::PendingApproval));
        assert!(job_ids.contains(&job.id));
    }
    assert_eq!(
        call_json(&harness, "get_limits", json!({})).await["queue_depth"],
        6
    );

    // Approvals remain human-only and live on the core Queue, not in MCP:
    // simulating the UI's human approval transitions the job and is audited.
    harness
        .backend
        .queue
        .approve(&job_ids[0])
        .expect("human approval via Queue");
    let approved: Vec<DownloadJob> = serde_json::from_value(
        call_json(&harness, "job_status", json!({"job_ids": [job_ids[0]]})).await,
    )
    .expect("approved job");
    assert_eq!(approved.len(), 1);
    assert!(matches!(approved[0].state, JobState::Queued));
    let approved_actor: String = conn
        .query_row(
            "SELECT actor FROM audit WHERE job_id = ?1 AND action = 'approved'",
            [&job_ids[0]],
            |row| row.get(0),
        )
        .expect("approved audit row");
    assert_eq!(approved_actor, "human");
    // queue_depth counts non-terminal jobs: 5 pending + 1 queued = 6.
    assert_eq!(
        call_json(&harness, "get_limits", json!({})).await["queue_depth"],
        6
    );

    drop(conn);
    harness.shutdown().await;
}

#[tokio::test]
async fn queue_downloads_applies_confidence_floor_and_dedupe_unchanged() {
    let harness = FullHarness::start(Vec::new(), fixture_search_results()).await;

    let low = call_json(
        &harness,
        "queue_downloads",
        json!({"items": [{
            "video_id": "lowConfVid1",
            "track_name": "Low",
            "artist_name": "Artist",
            "all_artists": ["Artist"],
            "use_artist_in_filename": true,
            "confidence": 59
        }]}),
    )
    .await;
    let low_outcomes: Vec<ProposalOutcome> =
        serde_json::from_value(low["outcomes"].clone()).expect("low outcomes");
    let low_job_id = match &low_outcomes[0] {
        ProposalOutcome::PendingApproval { job_id, reason } => {
            assert_eq!(*reason, ApprovalReason::ConfidenceBelowFloor);
            job_id.clone()
        }
        other => panic!("expected ConfidenceBelowFloor, got {other:?}"),
    };

    let at_floor = call_json(
        &harness,
        "queue_downloads",
        json!({"items": [{
            "video_id": "atFloorVid1",
            "track_name": "At Floor",
            "artist_name": "Artist",
            "all_artists": ["Artist"],
            "use_artist_in_filename": true,
            "confidence": 60
        }]}),
    )
    .await;
    let at_floor_outcomes: Vec<ProposalOutcome> =
        serde_json::from_value(at_floor["outcomes"].clone()).expect("floor outcomes");
    let queued_job_id = match &at_floor_outcomes[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        other => panic!("confidence at floor must be Queued, got {other:?}"),
    };

    // Duplicate video_id returns the existing job unchanged (gate 2).
    let duplicate = call_json(
        &harness,
        "queue_downloads",
        json!({"items": [{
            "video_id": "atFloorVid1",
            "track_name": "At Floor",
            "artist_name": "Artist",
            "all_artists": ["Artist"],
            "use_artist_in_filename": true,
            "confidence": 60
        }]}),
    )
    .await;
    let duplicate_outcome: Vec<ProposalOutcome> =
        serde_json::from_value(duplicate["outcomes"].clone()).expect("duplicate outcomes");
    match &duplicate_outcome[0] {
        ProposalOutcome::Queued { job_id } => assert_eq!(job_id, &queued_job_id),
        other => panic!("duplicate must return existing Queued job, got {other:?}"),
    }

    let limits = call_json(&harness, "get_limits", json!({})).await;
    assert_eq!(limits["queue_depth"], 2, "1 pending + 1 queued");

    let jobs: Vec<DownloadJob> = serde_json::from_value(
        call_json(
            &harness,
            "job_status",
            json!({"job_ids": [low_job_id, queued_job_id]}),
        )
        .await,
    )
    .expect("jobs");
    assert!(matches!(jobs[0].state, JobState::PendingApproval));
    assert!(matches!(jobs[1].state, JobState::Queued));
    assert!(jobs.iter().all(|job| job.requested_by == Initiator::Agent));

    harness.shutdown().await;
}

#[tokio::test]
async fn get_limits_reflects_live_config_changes_without_restarting_server() {
    let harness = FullHarness::start(Vec::new(), fixture_search_results()).await;
    let port_before = harness.server.port();

    let initial = call_json(&harness, "get_limits", json!({})).await;
    assert_eq!(initial["max_auto_batch"], 5);
    assert_eq!(initial["hourly_download_cap"], 50);
    assert_eq!(initial["confidence_floor"], 60);
    assert_eq!(initial["concurrent_downloads"], 2);

    let new_music_dir = harness.backend.temp.path().join("changed-music");
    harness.backend.config.update(|config| {
        config.music_dir = new_music_dir.clone();
        config.max_auto_batch = 2;
        config.hourly_download_cap = 7;
        config.confidence_floor = 42;
        config.concurrent_downloads = 3;
        config.match_query_suffix = "official audio".to_owned();
    });

    let updated = call_json(&harness, "get_limits", json!({})).await;
    assert_eq!(updated["music_dir"], new_music_dir.display().to_string());
    assert_eq!(updated["max_auto_batch"], 2);
    assert_eq!(updated["hourly_download_cap"], 7);
    assert_eq!(updated["confidence_floor"], 42);
    assert_eq!(updated["concurrent_downloads"], 3);
    assert_eq!(updated["queue_depth"], 0);
    assert_eq!(harness.server.port(), port_before, "same running server");

    let _ = call_json(
        &harness,
        "match_track",
        json!({
            "track": {"name": "Live", "artists": ["Suffix"], "duration_ms": 120_000},
            "limit": 1
        }),
    )
    .await;
    assert_eq!(
        harness.fixture.queries().last().cloned(),
        Some(("Suffix Live official audio".to_owned(), 1))
    );

    harness.shutdown().await;
}

#[tokio::test]
async fn server_binds_loopback_only_and_returns_actual_assigned_port() {
    let backend = TestBackend::new();
    let context = TuneportMcp::new(backend.facade.clone(), backend.config.clone());

    let server = context.start(0).await.expect("start on port 0");
    assert_ne!(server.port(), 0, "port 0 must resolve to an assigned port");
    assert_eq!(
        server.local_addr().ip(),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        "MCP must bind 127.0.0.1 only, never 0.0.0.0"
    );
    assert_eq!(
        server.local_addr().to_string(),
        format!("127.0.0.1:{}", server.port())
    );
    assert_eq!(
        server.endpoint_url(),
        format!("http://127.0.0.1:{}/mcp", server.port())
    );

    // A real rmcp client can reach the bound endpoint.
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(server.endpoint_url().to_owned()),
    );
    let client = ().serve(transport).await.expect("client connect");
    let limits = tool_json(&call_tool(&client, "get_limits", json!({})).await);
    assert_eq!(limits["max_auto_batch"], 5);
    let _ = client.cancel().await;

    // Binding the same port again fails with Error::Bind carrying the port.
    let port = server.port();
    match context.start(port).await {
        Err(Error::Bind {
            port: bound_port, ..
        }) => assert_eq!(bound_port, port),
        Ok(extra) => {
            extra.shutdown().await;
            panic!("a second server must not bind an in-use port");
        }
        Err(other) => panic!("unexpected error: {other}"),
    }

    server.shutdown().await;
}

#[tokio::test]
async fn unavailable_services_return_contextual_tool_errors_without_panicking() {
    let backend = TestBackend::new();
    let context = TuneportMcp::new(backend.facade.clone(), backend.config.clone());
    let (server, client) = connect_client(&context).await;

    let error = tool_error_text(&call_tool(&client, "list_collections", json!({})).await);
    assert!(error.starts_with("list_collections failed:"), "{error}");
    assert!(error.contains("Spotify is not connected"), "{error}");
    assert!(error.contains("connect Spotify"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &client,
            "list_tracks",
            json!({"collection_id": "liked_songs", "limit": 5, "offset": 0}),
        )
        .await,
    );
    assert!(error.starts_with("list_tracks failed:"), "{error}");
    assert!(error.contains("Spotify is not connected"), "{error}");

    // Input validation runs before availability checks.
    let error = tool_error_text(
        &call_tool(
            &client,
            "list_tracks",
            json!({"collection_id": "liked_songs", "limit": 51, "offset": 0}),
        )
        .await,
    );
    assert!(error.contains("between 1 and 50"), "{error}");
    assert!(!error.contains("not connected"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &client,
            "match_track",
            json!({
                "track": {"name": "Song", "artists": ["Artist"], "duration_ms": 180_000},
                "limit": 3
            }),
        )
        .await,
    );
    assert!(error.starts_with("match_track failed:"), "{error}");
    assert!(error.contains("YouTube is not ready"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &client,
            "search_youtube",
            json!({"query": "anything", "limit": 3}),
        )
        .await,
    );
    assert!(error.starts_with("search_youtube failed:"), "{error}");
    assert!(error.contains("YouTube is not ready"), "{error}");

    // Tools that do not need external clients still work.
    let limits = tool_json(&call_tool(&client, "get_limits", json!({})).await);
    assert_eq!(limits["max_auto_batch"], 5);
    let jobs = tool_json(&call_tool(&client, "job_status", json!({"all": true})).await);
    assert_eq!(jobs, json!([]));

    let _ = client.cancel().await;
    server.shutdown().await;
}

#[tokio::test]
async fn spotify_token_store_error_is_sanitized_at_the_mcp_boundary() {
    let stub = SpotifyStub::start(vec![token_response_with_rotation(
        "rotated-access-token-secret",
        "rotated-refresh-token-secret",
    )])
    .await;
    let token_dir = tempfile::tempdir().expect("token dir");
    let token_file = token_dir
        .path()
        .join("secret-config-dir")
        .join("spotify_token.json");
    let spotify_config = SpotifyClientConfig {
        client_id: TEST_CLIENT_ID.to_owned(),
        redirect_uri: DEFAULT_REDIRECT_URI.to_owned(),
        token_endpoint: stub.url("/token"),
        api_base_url: stub.base_url().to_owned(),
        token_file: token_file.clone(),
    };
    TokenStore::at(&token_file)
        .save_refresh_token(TEST_REFRESH_TOKEN)
        .await
        .expect("save initial token");
    let spotify = SpotifyClient::from_saved_token(spotify_config)
        .await
        .expect("load client from saved token");
    // Make persisting a rotated refresh token fail on rename over a directory,
    // producing a core TokenStore error whose Display contains the token path.
    std::fs::remove_file(&token_file).expect("remove token file");
    std::fs::create_dir_all(&token_file).expect("replace token file with directory");

    let backend = TestBackend::new();
    let context = TuneportMcp::new(backend.facade.clone(), backend.config.clone());
    context.set_spotify(Arc::new(spotify));
    let (server, client) = connect_client(&context).await;

    let result = call_tool(&client, "list_collections", json!({})).await;
    let error = tool_error_text(&result);
    assert!(error.starts_with("list_collections failed:"), "{error}");
    assert!(
        error.contains("Spotify token store operation") && error.contains("reconnect Spotify"),
        "{error}"
    );
    let forbidden = [
        token_file.display().to_string(),
        "secret-config-dir".to_owned(),
        "spotify_token.json".to_owned(),
        TEST_REFRESH_TOKEN.to_owned(),
        "rotated-refresh-token-secret".to_owned(),
        "rotated-access-token-secret".to_owned(),
        TEST_CLIENT_ID.to_owned(),
    ];
    for secret in &forbidden {
        assert!(
            !error.contains(secret),
            "secret {secret:?} leaked into MCP tool error: {error}"
        );
    }
    // The whole serialized result must be clean too.
    let serialized = serde_json::to_string(&result).expect("serialize tool result");
    for secret in &forbidden {
        assert!(
            !serialized.contains(secret),
            "secret {secret:?} leaked into MCP tool result JSON"
        );
    }

    let requests = stub.requests();
    assert_eq!(
        requests.len(),
        1,
        "failure happens before any Spotify API call"
    );
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/token");

    let _ = client.cancel().await;
    server.shutdown().await;
}
