//! Offline contract test: a real rmcp streamable-HTTP client against the
//! served loopback endpoint calls every tool. Spotify tools run against a
//! local axum server serving recorded-shape payloads through the real
//! `SpotifyClient`; YouTube tools use the crate-internal recorded search seam
//! so the contract test runs without network.

use serde_json::{Value, json};
use tuneport_core::model::{
    ApprovalReason, Collection, CollectionKind, DownloadJob, Initiator, JobState,
    LIKED_SONGS_COLLECTION_ID, MatchCandidate, ProposalOutcome, Track, TrackPage,
};
use tuneport_core::{build_match_query, score_search_results};

use super::helpers::{
    FullHarness, ScriptedResponse, call_tool, fixture_search_results, token_response,
    tool_error_text, tool_json,
};

const PROBE_FIXTURE: &str =
    include_str!("../../../tuneport-core/tests/fixtures/spotify_me_tracks_probe.json");
const TRACKS_PAGE_FIXTURE: &str =
    include_str!("../../../tuneport-core/tests/fixtures/spotify_me_tracks_page.json");
const PLAYLIST_TRACKS_FIXTURE: &str =
    include_str!("../../../tuneport-core/tests/fixtures/spotify_playlist_tracks.json");

const PLAYLIST_ID_WITH_NULL_OWNER: &str = "0lAuZbFkGxFk9vQ6mQxYxZ";

fn playlist_item_json(index: usize) -> String {
    let id = format!("pl{index:03}");
    let track_count = index + 1;
    format!(
        r#"{{"id":"{id}","name":"Playlist {index}","images":[{{"url":"https://example.test/{id}.jpg"}}],"tracks":{{"total":{track_count}}},"owner":{{"display_name":"Owner {id}"}}}}"#
    )
}

fn playlists_page_json(
    indices: std::ops::Range<usize>,
    total: u64,
    limit: u32,
    offset: u64,
) -> String {
    let items: Vec<String> = indices.map(playlist_item_json).collect();
    format!(
        r#"{{"items":[{}],"total":{total},"limit":{limit},"offset":{offset}}}"#,
        items.join(",")
    )
}

fn spotify_contract_responses() -> Vec<ScriptedResponse> {
    vec![
        // First Spotify call refreshes the access token.
        token_response("contract-access-token"),
        // list_collections page 1: liked-count probe + 50 of 51 playlists.
        ScriptedResponse::json(200, PROBE_FIXTURE),
        ScriptedResponse::json(200, playlists_page_json(0..50, 51, 50, 0)),
        // list_collections page 2: probe again + last playlist; core prepends
        // Liked Songs on every page, which the MCP tool must deduplicate.
        ScriptedResponse::json(200, PROBE_FIXTURE),
        ScriptedResponse::json(200, playlists_page_json(50..51, 51, 50, 50)),
        // list_tracks for Liked Songs (token is cached now).
        ScriptedResponse::json(200, TRACKS_PAGE_FIXTURE),
        // list_tracks for a playlist.
        ScriptedResponse::json(200, PLAYLIST_TRACKS_FIXTURE),
    ]
}

fn agent_proposed_items(count: usize) -> Vec<Value> {
    (0..count)
        .map(|index| {
            json!({
                "video_id": format!("agntVid{:04}", index + 1),
                "track_name": format!("Agent Song {}", index + 1),
                "artist_name": "Agent Artist",
                "all_artists": ["Agent Artist", "Featured Artist"],
                "use_artist_in_filename": true,
                "confidence": 90
            })
        })
        .collect()
}

async fn call_json(harness: &FullHarness, tool: &str, arguments: Value) -> Value {
    tool_json(&call_tool(&harness.client, tool, arguments).await)
}

#[tokio::test]
async fn real_rmcp_client_calls_every_tool_and_responses_match_spec_shapes() {
    let harness = FullHarness::start(spotify_contract_responses(), fixture_search_results()).await;

    // --- get_limits (initial, empty queue) ---
    let limits = call_json(&harness, "get_limits", json!({})).await;
    assert_eq!(
        limits.as_object().expect("limits object").len(),
        6,
        "get_limits must return exactly the six spec fields: {limits}"
    );
    assert_eq!(
        limits["music_dir"],
        harness.backend.queue_config.music_dir.display().to_string()
    );
    assert_eq!(limits["max_auto_batch"], 5);
    assert_eq!(limits["hourly_download_cap"], 50);
    assert_eq!(limits["confidence_floor"], 60);
    assert_eq!(limits["concurrent_downloads"], 2);
    assert_eq!(limits["queue_depth"], 0);

    // --- list_collections: all pages fetched, Liked Songs first and deduped ---
    let collections_value = call_json(&harness, "list_collections", json!({})).await;
    assert!(
        collections_value.is_array(),
        "list_collections returns [Collection]: {collections_value}"
    );
    let collections: Vec<Collection> =
        serde_json::from_value(collections_value).expect("deserialize [Collection]");
    assert_eq!(
        collections.len(),
        52,
        "1 liked + 51 playlists across 2 pages"
    );
    assert_eq!(collections[0].id, LIKED_SONGS_COLLECTION_ID);
    assert_eq!(collections[0].kind, CollectionKind::LikedSongs);
    assert_eq!(collections[0].name, "Liked Songs");
    assert_eq!(collections[0].owner, None);
    assert_eq!(collections[0].art, None);
    assert_eq!(collections[0].track_count, 137);
    assert_eq!(
        collections
            .iter()
            .filter(|collection| collection.id == LIKED_SONGS_COLLECTION_ID)
            .count(),
        1,
        "Liked Songs must appear exactly once across all pages"
    );
    assert_eq!(
        collections
            .iter()
            .filter(|collection| collection.kind == CollectionKind::LikedSongs)
            .count(),
        1
    );
    for (index, collection) in collections[1..].iter().enumerate() {
        assert_eq!(collection.id, format!("pl{index:03}"));
        assert_eq!(collection.kind, CollectionKind::Playlist);
        assert_eq!(collection.name, format!("Playlist {index}"));
        assert_eq!(collection.owner, Some(format!("Owner pl{index:03}")));
        assert_eq!(
            collection.art,
            Some(format!("https://example.test/pl{index:03}.jpg"))
        );
        assert_eq!(collection.track_count, (index + 1) as u64);
    }

    // --- list_tracks: Liked Songs page ---
    let liked_value = call_json(
        &harness,
        "list_tracks",
        json!({"collection_id": "liked_songs", "limit": 5, "offset": 1}),
    )
    .await;
    let liked_keys: Vec<&str> = liked_value
        .as_object()
        .expect("liked page object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(liked_keys.len(), 4);
    for field in ["tracks", "total", "limit", "offset"] {
        assert!(
            liked_keys.contains(&field),
            "missing {field}: {liked_value}"
        );
    }
    let liked_page: TrackPage =
        serde_json::from_value(liked_value).expect("deserialize liked TrackPage");
    assert_eq!(liked_page.total, 137);
    assert_eq!(liked_page.limit, 5);
    assert_eq!(liked_page.offset, 1);
    assert_eq!(liked_page.tracks.len(), 2);
    assert_eq!(liked_page.tracks[0].id, "3n3Ppam7vgaVa1iaRUc9Lp");
    assert_eq!(liked_page.tracks[0].name, "Test Song");
    assert_eq!(liked_page.tracks[0].artists, ["Artist A", "Artist B"]);
    assert_eq!(
        liked_page.tracks[0].album_name.as_deref(),
        Some("Test Album")
    );
    assert_eq!(liked_page.tracks[0].duration_ms, 210_000);
    assert!(liked_page.tracks[0].explicit);
    assert_eq!(liked_page.tracks[1].id, "2TpxZ7JUBn3uw46aR7qd6V");
    assert_eq!(liked_page.tracks[1].name, "Solo Song");
    assert_eq!(liked_page.tracks[1].artists, ["Solo"]);
    assert_eq!(liked_page.tracks[1].album_name.as_deref(), Some("Single"));
    assert_eq!(liked_page.tracks[1].album_art, None);
    assert_eq!(liked_page.tracks[1].duration_ms, 185_000);
    assert!(!liked_page.tracks[1].explicit);

    // --- list_tracks: playlist page ---
    let playlist_page: TrackPage = serde_json::from_value(
        call_json(
            &harness,
            "list_tracks",
            json!({
                "collection_id": PLAYLIST_ID_WITH_NULL_OWNER,
                "limit": 50,
                "offset": 0
            }),
        )
        .await,
    )
    .expect("deserialize playlist TrackPage");
    assert_eq!(playlist_page.total, 3);
    assert_eq!(playlist_page.limit, 100);
    assert_eq!(playlist_page.offset, 0);
    assert_eq!(playlist_page.tracks.len(), 2);
    assert_eq!(playlist_page.tracks[0].id, "4uLU6hMCjMI75M1A2tKUQC");
    assert_eq!(playlist_page.tracks[0].name, "Playlist Song One");
    assert_eq!(playlist_page.tracks[1].id, "1c8d5f3g7h9j2k4m6n8p0q");

    // --- match_track: shared core scoring, ranked, confidence set ---
    let match_value = call_json(
        &harness,
        "match_track",
        json!({
            "track": {"name": "Song", "artists": ["Artist"], "duration_ms": 180_000},
            "limit": 3
        }),
    )
    .await;
    assert!(match_value.is_array());
    for candidate in match_value.as_array().expect("match candidates") {
        let keys: Vec<&str> = candidate
            .as_object()
            .expect("candidate object")
            .keys()
            .map(String::as_str)
            .collect();
        for field in [
            "video_id",
            "title",
            "channel",
            "duration_secs",
            "confidence",
            "explicit",
            "clean",
            "thumbnail",
        ] {
            assert!(
                keys.contains(&field),
                "missing candidate field {field}: {candidate}"
            );
        }
    }
    let candidates: Vec<MatchCandidate> =
        serde_json::from_value(match_value).expect("deserialize [MatchCandidate]");
    let input_track = Track {
        id: String::new(),
        name: "Song".to_owned(),
        artists: vec!["Artist".to_owned()],
        album_name: None,
        album_art: None,
        duration_ms: 180_000,
        explicit: false,
    };
    let expected_candidates = score_search_results(
        &input_track,
        fixture_search_results().into_iter().take(3).collect(),
    );
    assert_eq!(
        candidates, expected_candidates,
        "match_track output must be identical to shared core scoring"
    );
    assert_eq!(
        candidates
            .iter()
            .map(|candidate| candidate.confidence)
            .collect::<Vec<_>>(),
        vec![Some(100), Some(94), Some(0)]
    );
    assert!(
        candidates
            .windows(2)
            .all(|pair| pair[0].confidence >= pair[1].confidence)
    );
    assert!(candidates[0].explicit);
    assert!(!candidates[0].clean);
    assert!(!candidates[1].explicit);
    assert!(candidates[1].clean);
    assert_eq!(
        harness.fixture.queries()[0],
        (build_match_query(&input_track, "autogenerated"), 3)
    );

    // --- search_youtube: confidence unset, flags computed, shared core mapping ---
    let search_value = call_json(
        &harness,
        "search_youtube",
        json!({"query": "raw youtube query", "limit": 4}),
    )
    .await;
    let search_candidates: Vec<MatchCandidate> =
        serde_json::from_value(search_value).expect("deserialize [MatchCandidate]");
    let expected_search: Vec<MatchCandidate> = fixture_search_results()
        .into_iter()
        .map(MatchCandidate::from)
        .collect();
    assert_eq!(
        search_candidates, expected_search,
        "search_youtube must map results exactly like shared core"
    );
    assert!(
        search_candidates
            .iter()
            .all(|candidate| candidate.confidence.is_none())
    );
    assert!(search_candidates[0].explicit);
    assert!(search_candidates[1].clean);
    assert_eq!(
        harness.fixture.queries()[1],
        ("raw youtube query".to_owned(), 4)
    );

    // --- queue_downloads: the only write path, agent batch of 6 pending ---
    let queue_value = call_json(
        &harness,
        "queue_downloads",
        json!({"items": agent_proposed_items(6), "note": "agent contract batch"}),
    )
    .await;
    assert_eq!(
        queue_value
            .as_object()
            .expect("queue response")
            .keys()
            .collect::<Vec<_>>(),
        vec!["outcomes"]
    );
    let outcomes: Vec<ProposalOutcome> =
        serde_json::from_value(queue_value["outcomes"].clone()).expect("outcomes");
    assert_eq!(outcomes.len(), 6);
    let mut job_ids = Vec::new();
    for outcome in &outcomes {
        match outcome {
            ProposalOutcome::PendingApproval { job_id, reason } => {
                assert_eq!(*reason, ApprovalReason::BatchOverLimit);
                assert!(!job_id.is_empty());
                job_ids.push(job_id.clone());
            }
            other => panic!("expected PendingApproval/BatchOverLimit, got {other:?}"),
        }
    }

    // --- job_status: job_ids lookup preserves requested order ---
    let requested: Vec<String> = job_ids.iter().rev().cloned().collect();
    let jobs_value = call_json(&harness, "job_status", json!({"job_ids": requested})).await;
    assert!(jobs_value.is_array());
    for job in jobs_value.as_array().expect("jobs array") {
        assert_eq!(job["state"], "pending_approval");
        assert_eq!(job["requested_by"], "agent");
        assert!(job["id"].is_string());
        assert!(job["video_id"].is_string());
        assert!(job["track_name"].is_string());
        assert!(job["artist_name"].is_string());
        assert!(job["all_artists"].is_array());
        assert!(job["use_artist_in_filename"].is_boolean());
        assert!(job["filename"].is_string());
        assert!(job["progress"].is_number());
        assert!(job["created_at"].is_string());
        assert!(job["updated_at"].is_string());
    }
    let jobs: Vec<DownloadJob> = serde_json::from_value(jobs_value).expect("jobs");
    assert_eq!(jobs.len(), 6);
    assert_eq!(
        jobs.iter().map(|job| job.id.clone()).collect::<Vec<_>>(),
        requested,
        "job_status must preserve requested id order"
    );
    for job in &jobs {
        assert_eq!(job.requested_by, Initiator::Agent);
        assert!(matches!(job.state, JobState::PendingApproval));
    }

    // --- job_status: all: true ---
    let all_jobs_value = call_json(&harness, "job_status", json!({"all": true})).await;
    let all_jobs: Vec<DownloadJob> = serde_json::from_value(all_jobs_value).expect("all jobs");
    assert_eq!(all_jobs.len(), 6);
    assert_eq!(
        all_jobs
            .iter()
            .map(|job| job.id.clone())
            .collect::<Vec<_>>(),
        job_ids
    );

    // --- get_limits reflects the queued pending jobs in queue_depth ---
    let limits_after = call_json(&harness, "get_limits", json!({})).await;
    assert_eq!(limits_after["queue_depth"], 6);

    // --- job_status input shape validation / missing ids ---
    let error = tool_error_text(&call_tool(&harness.client, "job_status", json!({})).await);
    assert!(error.starts_with("job_status failed:"), "{error}");
    assert!(
        error.contains("exactly one of job_ids or all: true"),
        "{error}"
    );

    let error = tool_error_text(
        &call_tool(
            &harness.client,
            "job_status",
            json!({"job_ids": job_ids, "all": true}),
        )
        .await,
    );
    assert!(error.contains("both were supplied"), "{error}");

    let error =
        tool_error_text(&call_tool(&harness.client, "job_status", json!({"all": false})).await);
    assert!(error.contains("all must be true"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &harness.client,
            "job_status",
            json!({"job_ids": ["missing-job-id-1", "missing-job-id-2"]}),
        )
        .await,
    );
    assert!(error.contains("job_status failed:"), "{error}");
    assert!(error.contains("missing-job-id-1"), "{error}");
    assert!(error.contains("missing-job-id-2"), "{error}");

    // --- input validation errors are contextual ---
    let error = tool_error_text(
        &call_tool(
            &harness.client,
            "list_tracks",
            json!({"collection_id": "liked_songs", "limit": 51, "offset": 0}),
        )
        .await,
    );
    assert!(error.starts_with("list_tracks failed:"), "{error}");
    assert!(error.contains("limit"), "{error}");
    assert!(error.contains("50"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &harness.client,
            "list_tracks",
            json!({"collection_id": "liked_songs", "limit": 0, "offset": 0}),
        )
        .await,
    );
    assert!(error.starts_with("list_tracks failed:"), "{error}");
    assert!(error.contains("between 1 and 50"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &harness.client,
            "list_tracks",
            json!({"collection_id": "bad/id", "limit": 50, "offset": 0}),
        )
        .await,
    );
    assert!(error.starts_with("list_tracks failed:"), "{error}");
    assert!(error.contains("invalid Spotify playlist id"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &harness.client,
            "match_track",
            json!({
                "track": {"name": "Song", "artists": ["Artist"], "duration_ms": 180_000},
                "limit": 16
            }),
        )
        .await,
    );
    assert!(error.starts_with("match_track failed:"), "{error}");
    assert!(error.contains("between 1 and 15"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &harness.client,
            "match_track",
            json!({
                "track": {"name": "Song", "artists": ["Artist"], "duration_ms": 180_000},
                "limit": 0
            }),
        )
        .await,
    );
    assert!(error.contains("between 1 and 15"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &harness.client,
            "match_track",
            json!({
                "track": {"name": "   ", "artists": ["Artist"], "duration_ms": 180_000},
                "limit": 1
            }),
        )
        .await,
    );
    assert!(error.contains("track.name must not be blank"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &harness.client,
            "search_youtube",
            json!({"query": "x", "limit": 16}),
        )
        .await,
    );
    assert!(error.starts_with("search_youtube failed:"), "{error}");
    assert!(error.contains("between 1 and 15"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &harness.client,
            "search_youtube",
            json!({"query": "x", "limit": 0}),
        )
        .await,
    );
    assert!(error.contains("between 1 and 15"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &harness.client,
            "search_youtube",
            json!({"query": "  ", "limit": 1}),
        )
        .await,
    );
    assert!(error.contains("query must not be blank"), "{error}");

    let error = tool_error_text(
        &call_tool(
            &harness.client,
            "queue_downloads",
            json!({"items": [{
                "video_id": "agntVid0001",
                "track_name": "Song",
                "artist_name": "Artist",
                "all_artists": ["Artist"],
                "use_artist_in_filename": true,
                "confidence": 101
            }]}),
        )
        .await,
    );
    assert!(error.starts_with("queue_downloads failed:"), "{error}");
    assert!(
        error.contains("confidence must be between 0 and 100"),
        "{error}"
    );

    // --- live config: reflected without restarting the server ---
    let new_music_dir = harness.backend.temp.path().join("new-music");
    harness.backend.config.update(|config| {
        config.music_dir = new_music_dir.clone();
        config.max_auto_batch = 2;
        config.hourly_download_cap = 7;
        config.confidence_floor = 42;
        config.concurrent_downloads = 3;
        config.match_query_suffix = "official audio".to_owned();
    });
    let limits_updated = call_json(&harness, "get_limits", json!({})).await;
    assert_eq!(
        limits_updated["music_dir"],
        new_music_dir.display().to_string()
    );
    assert_eq!(limits_updated["max_auto_batch"], 2);
    assert_eq!(limits_updated["hourly_download_cap"], 7);
    assert_eq!(limits_updated["confidence_floor"], 42);
    assert_eq!(limits_updated["concurrent_downloads"], 3);
    assert_eq!(limits_updated["queue_depth"], 6);

    let _ = call_json(
        &harness,
        "match_track",
        json!({
            "track": {"name": "Song", "artists": ["Artist"], "duration_ms": 180_000},
            "limit": 2
        }),
    )
    .await;
    assert_eq!(
        harness.fixture.queries().last().cloned(),
        Some(("Artist Song official audio".to_owned(), 2)),
        "match_track must use the live match_query_suffix"
    );

    // --- verify recorded Spotify HTTP traffic (token refresh + pagination) ---
    assert!(
        harness
            .token_dir
            .path()
            .join("tuneport")
            .join("spotify_token.json")
            .is_file(),
        "saved test token stays in the token dir"
    );
    let raw_requests = harness.stub.requests();
    assert!(
        raw_requests[0].body.contains("grant_type=refresh_token"),
        "first Spotify request refreshes the access token"
    );
    let requests: Vec<(String, String)> = raw_requests
        .into_iter()
        .map(|request| (request.method, request.path))
        .collect();
    assert_eq!(
        requests,
        vec![
            ("POST".to_owned(), "/token".to_owned()),
            (
                "GET".to_owned(),
                "/v1/me/tracks?limit=1&offset=0".to_owned()
            ),
            (
                "GET".to_owned(),
                "/v1/me/playlists?limit=50&offset=0".to_owned()
            ),
            (
                "GET".to_owned(),
                "/v1/me/tracks?limit=1&offset=0".to_owned()
            ),
            (
                "GET".to_owned(),
                "/v1/me/playlists?limit=50&offset=50".to_owned()
            ),
            (
                "GET".to_owned(),
                "/v1/me/tracks?limit=5&offset=1".to_owned()
            ),
            (
                "GET".to_owned(),
                format!("/v1/playlists/{PLAYLIST_ID_WITH_NULL_OWNER}/tracks?limit=50&offset=0")
            ),
        ],
        "validation errors must not trigger Spotify requests"
    );

    harness.shutdown().await;
}
