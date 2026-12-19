//! Tool registry and JSON-schema tests: exact tool set, no approve/reject,
//! agent-facing descriptions, and input/output schemas.

use std::collections::BTreeSet;

use serde_json::Value;

use super::helpers::{FullHarness, fixture_search_results};

fn schema_value(schema: &rmcp::model::JsonObject) -> Value {
    Value::Object(schema.clone())
}

fn tool<'a>(tools: &'a [rmcp::model::Tool], name: &str) -> &'a rmcp::model::Tool {
    tools
        .iter()
        .find(|tool| tool.name == name)
        .unwrap_or_else(|| panic!("tool {name} not registered"))
}

fn property<'a>(schema: &'a Value, name: &str) -> &'a Value {
    schema
        .get("properties")
        .and_then(|properties| properties.get(name))
        .unwrap_or_else(|| panic!("missing property {name} in schema {schema}"))
}

fn required_set(schema: &Value) -> BTreeSet<String> {
    schema
        .get("required")
        .and_then(Value::as_array)
        .map(|required| {
            required
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn schema_type_allows(schema: &Value, expected: &str) -> bool {
    match &schema["type"] {
        Value::String(kind) => kind == expected,
        Value::Array(kinds) => kinds.iter().any(|kind| kind == expected),
        _ => false,
    }
}

fn resolve_ref<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    if let Some(reference) = node.get("$ref").and_then(Value::as_str) {
        let name = reference
            .strip_prefix("#/$defs/")
            .unwrap_or_else(|| panic!("unsupported ref {reference}"));
        root.get("$defs")
            .and_then(|defs| defs.get(name))
            .unwrap_or_else(|| panic!("unresolved ref {reference}"))
    } else {
        node
    }
}

#[tokio::test]
async fn tool_registry_exact_set_no_approve_reject_and_schemas_match_spec() {
    let harness = FullHarness::start(Vec::new(), fixture_search_results()).await;
    let tools = harness
        .client
        .list_all_tools()
        .await
        .expect("tools/list through real rmcp client");

    let names: BTreeSet<String> = tools.iter().map(|tool| tool.name.to_string()).collect();
    let expected: BTreeSet<String> = [
        "get_limits",
        "list_collections",
        "list_tracks",
        "match_track",
        "search_youtube",
        "queue_downloads",
        "job_status",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(names, expected, "registered tool set must be the spec set");
    for forbidden in ["approve", "reject", "approved", "rejected", "queue_approve"] {
        assert!(
            !names.iter().any(|name| name == forbidden),
            "forbidden tool {forbidden} must not exist"
        );
    }
    assert!(
        !names
            .iter()
            .any(|name| name.contains("approve") || name.contains("reject")),
        "no approve/reject tool may be registered: {names:?}"
    );

    for rmcp_tool in &tools {
        let description = rmcp_tool
            .description
            .as_deref()
            .unwrap_or_else(|| panic!("{} has no description", rmcp_tool.name));
        assert!(!description.is_empty());
        assert!(
            description.to_lowercase().contains("human-only"),
            "{} description must state approvals are human-only: {description}",
            rmcp_tool.name
        );
        assert!(
            description.to_lowercase().contains("approve"),
            "{} description must mention approvals: {description}",
            rmcp_tool.name
        );
        let input = schema_value(&rmcp_tool.input_schema);
        assert_eq!(
            input["type"], "object",
            "{} input schema must be an object",
            rmcp_tool.name
        );
    }

    // Object-root outputs advertise outputSchema through the wire;
    // rmcp strips non-object output schemas (SPEC legacy-peer compatibility)
    // for the bare array outputs, so those declarations are checked below
    // through schema_for_output directly.
    for name in ["get_limits", "list_tracks", "queue_downloads"] {
        assert!(
            tool(&tools, name).output_schema.is_some(),
            "{name} should advertise an output schema"
        );
    }
    for name in [
        "list_collections",
        "match_track",
        "search_youtube",
        "job_status",
    ] {
        assert!(
            tool(&tools, name).output_schema.is_none(),
            "{name} output is an array; rmcp strips non-object output schemas for legacy peers"
        );
    }

    // --- descriptions state side effects and limits ---
    let read_only = [
        "get_limits",
        "list_collections",
        "list_tracks",
        "match_track",
        "search_youtube",
        "job_status",
    ];
    for name in read_only {
        let description = tool(&tools, name).description.as_deref().unwrap();
        assert!(
            description.starts_with("Read-only:"),
            "{name} must state absence of side effects: {description}"
        );
        assert!(description.contains("No side effects and no writes"));
    }
    let queue_description = tool(&tools, "queue_downloads")
        .description
        .as_deref()
        .unwrap();
    assert!(queue_description.starts_with("WRITE"));
    assert!(queue_description.contains("only write tool"));
    assert!(queue_description.contains("max_auto_batch"));
    assert!(queue_description.contains("confidence_floor"));
    assert!(
        queue_description.contains("PendingApproval")
            || queue_description.contains("pending_approval")
    );
    assert!(queue_description.contains("Jobs panel"));
    assert!(queue_description.contains("Initiator::Agent"));
    assert!(queue_description.contains("batch_over_limit"));
    assert!(queue_description.contains("confidence_below_floor"));

    assert!(
        tool(&tools, "get_limits")
            .description
            .as_deref()
            .unwrap()
            .contains("queue_depth")
    );
    assert!(
        tool(&tools, "list_tracks")
            .description
            .as_deref()
            .unwrap()
            .contains("1..=50")
    );
    assert!(
        tool(&tools, "match_track")
            .description
            .as_deref()
            .unwrap()
            .contains("1..=15")
    );
    assert!(
        tool(&tools, "search_youtube")
            .description
            .as_deref()
            .unwrap()
            .contains("1..=15")
    );
    assert!(
        tool(&tools, "list_collections")
            .description
            .as_deref()
            .unwrap()
            .contains("Liked Songs")
    );
    assert!(
        tool(&tools, "job_status")
            .description
            .as_deref()
            .unwrap()
            .contains("exactly one")
    );

    // --- input schemas ---
    let get_limits_input = schema_value(&tool(&tools, "get_limits").input_schema);
    assert_eq!(get_limits_input["properties"], serde_json::json!({}));
    let list_collections_input = schema_value(&tool(&tools, "list_collections").input_schema);
    assert_eq!(list_collections_input["properties"], serde_json::json!({}));

    let list_tracks_input = schema_value(&tool(&tools, "list_tracks").input_schema);
    assert_eq!(
        required_set(&list_tracks_input),
        ["collection_id", "limit", "offset"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );
    assert_eq!(property(&list_tracks_input, "limit")["minimum"], 1);
    assert_eq!(property(&list_tracks_input, "limit")["maximum"], 50);
    assert_eq!(property(&list_tracks_input, "offset")["type"], "integer");

    let match_input = schema_value(&tool(&tools, "match_track").input_schema);
    assert_eq!(
        required_set(&match_input),
        ["limit", "track"].into_iter().map(str::to_owned).collect()
    );
    assert_eq!(property(&match_input, "limit")["minimum"], 1);
    assert_eq!(property(&match_input, "limit")["maximum"], 15);
    let track_schema = resolve_ref(&match_input, property(&match_input, "track"));
    assert_eq!(
        required_set(track_schema),
        ["artists", "duration_ms", "name"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );
    assert_eq!(property(track_schema, "artists")["type"], "array");
    assert_eq!(property(track_schema, "duration_ms")["type"], "integer");

    let search_input = schema_value(&tool(&tools, "search_youtube").input_schema);
    assert_eq!(
        required_set(&search_input),
        ["limit", "query"].into_iter().map(str::to_owned).collect()
    );
    assert_eq!(property(&search_input, "limit")["minimum"], 1);
    assert_eq!(property(&search_input, "limit")["maximum"], 15);
    assert_eq!(property(&search_input, "query")["type"], "string");

    let queue_input = schema_value(&tool(&tools, "queue_downloads").input_schema);
    assert_eq!(
        required_set(&queue_input),
        ["items"].into_iter().map(str::to_owned).collect(),
        "note is optional"
    );
    assert_eq!(property(&queue_input, "items")["type"], "array");
    let queue_schema_text = queue_input.to_string();
    for field in [
        "video_id",
        "track_name",
        "artist_name",
        "all_artists",
        "use_artist_in_filename",
        "confidence",
    ] {
        assert!(
            queue_schema_text.contains(&format!("\"{field}\"")),
            "queue_downloads schema missing {field}: {queue_input}"
        );
    }
    assert!(schema_type_allows(property(&queue_input, "note"), "string"));
    assert!(schema_type_allows(property(&queue_input, "note"), "null"));

    let status_input = schema_value(&tool(&tools, "job_status").input_schema);
    assert!(schema_type_allows(
        property(&status_input, "job_ids"),
        "array"
    ));
    assert!(schema_type_allows(
        property(&status_input, "all"),
        "boolean"
    ));
    assert!(
        required_set(&status_input).is_empty(),
        "job_status fields are individually optional with exclusive-shape validation in the tool"
    );

    // --- annotations reflect read-only vs write ---
    assert_eq!(
        tool(&tools, "get_limits")
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.read_only_hint),
        Some(true)
    );
    assert_eq!(
        tool(&tools, "queue_downloads")
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.read_only_hint),
        Some(false)
    );

    // --- output schemas exist with expected top-level shapes/fields ---
    let limits_output = schema_value(tool(&tools, "get_limits").output_schema.as_ref().unwrap());
    let limits_text = limits_output.to_string();
    for field in [
        "music_dir",
        "max_auto_batch",
        "hourly_download_cap",
        "confidence_floor",
        "concurrent_downloads",
        "queue_depth",
    ] {
        assert!(
            limits_text.contains(&format!("\"{field}\"")),
            "get_limits output schema missing {field}: {limits_output}"
        );
    }
    let collections_output = schema_value(
        rmcp::handler::server::tool::schema_for_output::<Vec<tuneport_core::Collection>>().as_ref(),
    );
    assert_eq!(collections_output["type"], "array");
    assert!(
        collections_output.to_string().contains("\"track_count\""),
        "list_collections output schema missing Collection fields: {collections_output}"
    );
    let tracks_output = schema_value(tool(&tools, "list_tracks").output_schema.as_ref().unwrap());
    let tracks_text = tracks_output.to_string();
    for field in ["tracks", "total", "limit", "offset"] {
        assert!(
            tracks_text.contains(&format!("\"{field}\"")),
            "list_tracks output schema missing {field}: {tracks_output}"
        );
    }
    let match_output = schema_value(
        rmcp::handler::server::tool::schema_for_output::<Vec<tuneport_core::MatchCandidate>>()
            .as_ref(),
    );
    assert_eq!(
        match_output["type"], "array",
        "match_track output is [MatchCandidate]"
    );
    let match_output_text = match_output.to_string();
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
            match_output_text.contains(&format!("\"{field}\"")),
            "match_track output schema missing {field}: {match_output}"
        );
    }
    let queue_output = schema_value(
        tool(&tools, "queue_downloads")
            .output_schema
            .as_ref()
            .unwrap(),
    );
    let queue_output_text = queue_output.to_string();
    assert!(queue_output_text.contains("\"outcomes\""));
    assert!(queue_output_text.contains("\"pending_approval\""));
    assert!(queue_output_text.contains("\"batch_over_limit\""));
    let status_output = schema_value(
        rmcp::handler::server::tool::schema_for_output::<Vec<tuneport_core::DownloadJob>>()
            .as_ref(),
    );
    assert_eq!(status_output["type"], "array");
    let status_text = status_output.to_string();
    for field in [
        "id",
        "video_id",
        "track_name",
        "artist_name",
        "all_artists",
        "use_artist_in_filename",
        "filename",
        "requested_by",
        "progress",
        "created_at",
        "updated_at",
        "state",
        "output_path",
    ] {
        assert!(
            status_text.contains(&format!("\"{field}\"")),
            "job_status output schema missing {field}: {status_output}"
        );
    }

    harness.shutdown().await;
}
