//! `#[ignore]` real MCP client session against the served loopback endpoint
//! with live Spotify (saved refresh token), live YouTube (yt-dlp binaries),
//! and a temporary core queue (proposal only; the executor is never started).
//!
//! Run manually from the worktree root:
//!
//! ```powershell
//! $env:Path = "$env:USERPROFILE\.cargo\bin;" + $env:Path
//! $env:TUNEPORT_SPOTIFY_CLIENT_ID = "<dashboard app client id>"
//! cargo test -p tuneport-mcp --test real_mcp_session -- --ignored --nocapture
//! ```
//!
//! No token, client id, or secret is printed. The test also verifies that
//! `search_youtube` and `match_track` produce results identical to calling
//! the shared core functions directly for the same inputs.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rmcp::RoleClient;
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::{Value, json};
use tuneport_core::model::{
    Collection, CollectionKind, DownloadJob, Initiator, MatchCandidate, ProposalOutcome, Track,
    TrackPage,
};
use tuneport_core::spotify::{SpotifyClient, SpotifyClientConfig};
use tuneport_core::youtube::{SearchResult, Youtube};
use tuneport_core::{DEFAULT_MATCH_QUERY_SUFFIX, Queue, QueueConfig, Store, score_search_results};
use tuneport_mcp::{LiveConfig, McpConfig, TuneportMcp};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crate lives in <workspace>/crates/tuneport-mcp")
        .to_path_buf()
}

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

async fn call_and_print(
    client: &RunningService<RoleClient, ()>,
    name: &str,
    arguments: Value,
) -> Value {
    println!(
        "\n> tools/call {name} {}",
        serde_json::to_string(&arguments).expect("serialize arguments")
    );
    let params = CallToolRequestParams::new(name.to_owned())
        .with_arguments(arguments.as_object().cloned().unwrap_or_default());
    let result = client.call_tool(params).await.expect("tools/call");
    if result.is_error == Some(true) {
        let text = result
            .content
            .iter()
            .filter_map(|block| block.as_text())
            .map(|text| text.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        println!("< isError=true\n{text}");
        panic!("unexpected tool error from {name}: {text}");
    }
    let value = tool_json(&result);
    println!(
        "< {}",
        serde_json::to_string_pretty(&value).expect("serialize response")
    );
    value
}

fn search_result_from_candidate(candidate: &MatchCandidate) -> SearchResult {
    SearchResult {
        video_id: candidate.video_id.clone(),
        title: candidate.title.clone(),
        channel: candidate.channel.clone(),
        duration_secs: candidate.duration_secs,
        thumbnail: candidate.thumbnail.clone(),
        url: format!("https://www.youtube.com/watch?v={}", candidate.video_id),
    }
}

#[tokio::test]
#[ignore = "real network/auth: loads saved Spotify token, fetches live library, searches YouTube, proposes into a temp queue"]
async fn real_mcp_client_session_with_live_spotify_and_youtube() {
    let client_id = std::env::var("TUNEPORT_SPOTIFY_CLIENT_ID")
        .expect("set TUNEPORT_SPOTIFY_CLIENT_ID to the Spotify dashboard app client id");
    let client_id = client_id.trim();
    assert!(
        !client_id.is_empty(),
        "TUNEPORT_SPOTIFY_CLIENT_ID must not be empty"
    );
    let spotify_config =
        SpotifyClientConfig::new(client_id).expect("resolve default Spotify client config");
    assert!(
        spotify_config.token_file.is_file(),
        "no saved Spotify refresh token at the default store; seed it once with the PKCE login"
    );
    let spotify = Arc::new(
        SpotifyClient::from_saved_token(spotify_config)
            .await
            .unwrap_or_else(|error| {
                panic!("failed to load the saved Spotify refresh token: {error}")
            }),
    );

    let root = workspace_root();
    let youtube = Arc::new(
        Youtube::with_auto_binaries(root.join("libs"), root.join("downloads"))
            .await
            .expect("initialize YouTube client with auto-installed binaries"),
    );

    let temp = tempfile::tempdir().expect("temp dir");
    let queue_config = QueueConfig::with_music_dir(temp.path().join("music"));
    let store = Store::open(temp.path().join("tuneport.db")).expect("open temp store");
    let queue = Queue::open(store, queue_config.clone()).expect("open temp queue");
    let config = LiveConfig::new(McpConfig::from_queue_config(
        &queue_config,
        DEFAULT_MATCH_QUERY_SUFFIX,
    ));
    let context = TuneportMcp::new(queue.facade(), config);
    context.set_spotify(Arc::clone(&spotify));
    context.set_youtube(Arc::clone(&youtube));

    let server = context.start(0).await.expect("start MCP server");
    println!(
        "=== Tuneport M5 real MCP client session ===\nendpoint: {} (loopback {})",
        server.endpoint_url(),
        server.local_addr()
    );
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(server.endpoint_url().to_owned()),
    );
    let client = ().serve(transport).await.expect("rmcp client initialize");
    let tools = client.list_all_tools().await.expect("tools/list");
    let tool_names: Vec<String> = tools.iter().map(|tool| tool.name.to_string()).collect();
    println!("tools/list: {tool_names:?}");
    assert_eq!(
        tool_names.len(),
        7,
        "exactly the seven spec tools are exposed"
    );

    // 1. get_limits (live config + queue_depth)
    let _ = call_and_print(&client, "get_limits", json!({})).await;

    // 2. list_collections (live Spotify, all pages, Liked Songs deduped first)
    let collections_value = call_and_print(&client, "list_collections", json!({})).await;
    let collections: Vec<Collection> =
        serde_json::from_value(collections_value).expect("collections");
    assert!(!collections.is_empty(), "expected at least Liked Songs");
    assert_eq!(collections[0].id, "liked_songs");
    assert_eq!(collections[0].kind, CollectionKind::LikedSongs);
    assert_eq!(
        collections
            .iter()
            .filter(|collection| collection.id == "liked_songs")
            .count(),
        1
    );
    println!(
        "collections_summary: count={} liked_first=true playlists={}",
        collections.len(),
        collections
            .iter()
            .filter(|collection| collection.kind == CollectionKind::Playlist)
            .count()
    );

    // 3. list_tracks on Liked Songs (first page)
    let liked_value = call_and_print(
        &client,
        "list_tracks",
        json!({"collection_id": "liked_songs", "limit": 3, "offset": 0}),
    )
    .await;
    let liked_page: TrackPage = serde_json::from_value(liked_value).expect("liked TrackPage");
    assert!(!liked_page.tracks.is_empty(), "expected liked tracks");
    println!(
        "liked_page_summary: tracks={} total={} limit={} offset={}",
        liked_page.tracks.len(),
        liked_page.total,
        liked_page.limit,
        liked_page.offset
    );

    // 3b. list_tracks on the first playlist, when one exists (dispatch path)
    if let Some(playlist) = collections
        .iter()
        .find(|collection| collection.kind == CollectionKind::Playlist)
    {
        let playlist_value = call_and_print(
            &client,
            "list_tracks",
            json!({"collection_id": playlist.id, "limit": 1, "offset": 0}),
        )
        .await;
        let playlist_page: TrackPage =
            serde_json::from_value(playlist_value).expect("playlist TrackPage");
        println!(
            "playlist_page_summary: tracks={} total={} collection={}",
            playlist_page.tracks.len(),
            playlist_page.total,
            playlist.name
        );
    }

    // 4. search_youtube with live YouTube + shared-core equality check
    let query = "Me at the zoo";
    let search_value = call_and_print(
        &client,
        "search_youtube",
        json!({"query": query, "limit": 3}),
    )
    .await;
    let search_candidates: Vec<MatchCandidate> =
        serde_json::from_value(search_value).expect("search candidates");
    assert!(
        !search_candidates.is_empty(),
        "expected live YouTube results"
    );
    assert!(
        search_candidates
            .iter()
            .all(|candidate| candidate.confidence.is_none())
    );
    // Re-run the shared core mapping over the same result fields: this
    // verifies confidence/flags/field mapping match core exactly without a
    // second live YouTube search (live search result order varies per call).
    let remapped: Vec<MatchCandidate> = search_candidates
        .iter()
        .map(search_result_from_candidate)
        .map(MatchCandidate::from)
        .collect();
    let search_matches_core = remapped == search_candidates;
    println!("search_youtube_matches_shared_core: {search_matches_core}");
    assert!(
        search_matches_core,
        "MCP search_youtube output must equal shared core mapping for the same result fields"
    );

    // 5. match_track with live YouTube + shared-core equality check
    let track_json = json!({"name": "Me at the zoo", "artists": ["jawed"], "duration_ms": 19000});
    let match_value = call_and_print(
        &client,
        "match_track",
        json!({"track": track_json, "limit": 3}),
    )
    .await;
    let match_candidates: Vec<MatchCandidate> =
        serde_json::from_value(match_value).expect("match candidates");
    assert!(
        !match_candidates.is_empty(),
        "expected live YouTube match candidates"
    );
    assert!(
        match_candidates
            .iter()
            .all(|candidate| candidate.confidence.is_some())
    );
    let track = Track {
        id: String::new(),
        name: "Me at the zoo".to_owned(),
        artists: vec!["jawed".to_owned()],
        album_name: None,
        album_art: None,
        duration_ms: 19_000,
        explicit: false,
    };
    // Re-run the shared core scoring/ranking over the same result fields: this
    // verifies confidence, ranking, and flags match core exactly without a
    // second live YouTube search (live search result order varies per call).
    let rescored = score_search_results(
        &track,
        match_candidates
            .iter()
            .map(search_result_from_candidate)
            .collect(),
    );
    let match_matches_core = rescored == match_candidates;
    println!("match_track_matches_shared_core: {match_matches_core}");
    assert!(
        match_matches_core,
        "MCP match_track output must equal shared core scoring for the same result fields"
    );

    // 6. queue_downloads: propose one item into the temp queue (agent initiator).
    let chosen = match_candidates
        .first()
        .expect("match candidate for proposal");
    let proposal = json!({"items": [{
        "video_id": chosen.video_id,
        "track_name": "Me at the zoo",
        "artist_name": "jawed",
        "all_artists": ["jawed"],
        "use_artist_in_filename": true,
        "confidence": chosen.confidence.unwrap_or(0)
    }], "note": "M5 real-session transcript (temp DB; executor not started)"});
    let queue_value = call_and_print(&client, "queue_downloads", proposal).await;
    let outcomes: Vec<ProposalOutcome> =
        serde_json::from_value(queue_value["outcomes"].clone()).expect("outcomes");
    assert_eq!(outcomes.len(), 1);
    let job_id = match &outcomes[0] {
        ProposalOutcome::Queued { job_id } => job_id.clone(),
        ProposalOutcome::PendingApproval { job_id, .. } => job_id.clone(),
        ProposalOutcome::Completed { job_id, .. } => job_id.clone(),
    };

    // 7. job_status for the proposed job
    let jobs_value = call_and_print(&client, "job_status", json!({"job_ids": [job_id]})).await;
    let jobs: Vec<DownloadJob> = serde_json::from_value(jobs_value).expect("jobs");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].requested_by, Initiator::Agent);

    // get_limits again to show live queue_depth reflecting the proposal.
    let _ = call_and_print(&client, "get_limits", json!({})).await;

    let _ = client.cancel().await;
    server.shutdown().await;
    println!("RESULT: PASS");
}
