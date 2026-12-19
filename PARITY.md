# Tuneport Parity Review — P1–P8 and Documented Drops

Status: **prepared for owner sign-off at the M7 cutover**. This is the
owner-facing parity artifact required by `specs/09-coordination.md` (M7 DoD)
and `specs/08-testing.md` (Parity enforcement): every kept behavior from the
charter parity table (`specs/00-charter.md` P1–P8) maps to named Rust tests,
and every dropped behavior has its rationale and citation.

At M7 the legacy Next.js/TypeScript app and its tests were removed from the
tree. The Rust tests below keep the TS test-case parity in their names and
comments (`ts_*` tests port `filename.test.ts` / `youtubeService.test.ts`
cases); the original TS sources remain in git history before this cutover.
Unless marked `#[ignore]`, every test listed here runs in
`cargo test --workspace`. Ignored tests are real-network/real-auth tests run
manually before releases (`specs/08-testing.md`); their recorded validation
evidence lives in the cited spec validation records.

## How to re-verify

| Check | Command |
| --- | --- |
| Format | `cargo fmt --all -- --check` |
| Lint + type-check | `cargo clippy --workspace --all-targets -- -D warnings` |
| Unit/integration tests (all P1–P8 regular tests) | `cargo test --workspace` |
| Licenses/advisories | `cargo deny --workspace check licenses advisories` |
| UI scene inventory | `cargo run -p tuneport-app -- --list-scenes` |

Real-network/real-auth tests (manual; Windows PowerShell; prepend Rust's
cargo bin if needed):

| Area | Command | Prerequisites |
| --- | --- | --- |
| YouTube client (search, resolve, 320 kbps MP3 download, binary reuse) | `cargo test -p tuneport-core --test youtube_network -- --ignored --nocapture --test-threads=1` | Network; auto-installs binaries into `./libs` |
| Queue executor end-to-end (P3 filename + P8 MP3) | `cargo test -p tuneport-core --test queue_e2e -- --ignored --nocapture --test-threads=1` | Network; `./libs` auto-installed |
| Spotify real-auth library browse (P7) | `cargo test -p tuneport-core --test spotify_real_auth -- --ignored --nocapture` | `TUNEPORT_SPOTIFY_CLIENT_ID`, browser PKCE login, redirect URI `http://127.0.0.1:8765/callback` registered |
| Real-library auto-match (P4–P6 on live data) | `cargo test -p tuneport-core --test matching_real_library -- --ignored --nocapture` | `TUNEPORT_SPOTIFY_CLIENT_ID` + saved `spotify_token.json` |
| Real MCP client session (live Spotify/YouTube) | `cargo test -p tuneport-mcp --test real_mcp_session -- --ignored --nocapture` | `TUNEPORT_SPOTIFY_CLIENT_ID` + saved `spotify_token.json` |
| UI scripted headless flow (select → match → queue → complete) | `cargo test -p tuneport-app --test e2e_flow -- --ignored --nocapture` | Network; auto-installs binaries |
| All ignored network tests (CI manual job) | `cargo test --workspace -- --ignored` | Windows, network, owner/CI machine |

## Parity map P1–P8

### P1 — Featured-artist extraction (`src/utils/filename.ts` + `filename.test.ts`)

Kept (ported faithfully, including TS quirks). Implementation:
`crates/tuneport-core/src/filename.rs::extract_featured_artists`.

- TS parity cases (`crates/tuneport-core/src/filename.rs`):
  `ts_extracts_feat_artists_from_title`,
  `ts_extracts_ft_artists_from_title`,
  `ts_extracts_parenthesized_feat_artists`,
  `ts_extracts_multiple_featured_artists_separated_by_comma_and_ampersand`,
  `ts_returns_original_title_and_artists_when_no_featured_artists`,
  `ts_prevents_duplicate_artists_case_insensitive`,
  `ts_handles_case_insensitive_feat_matching`,
  `ts_does_not_mutate_the_input_array`,
  `ts_handles_parenthesized_ft_variant`,
  `ts_only_processes_the_first_feat_string_found`,
  `ts_trims_whitespace_from_extracted_title`,
  `ts_handles_empty_featured_artist_name_gracefully`.
- Dedicated quirks (`crates/tuneport-core/src/filename.rs`):
  `quirk_feat_marker_priority_follows_feat_strings_order`,
  `quirk_js_split_uses_all_occurrences_and_takes_second_segment`,
  `quirk_empty_feat_keeps_original_untrimmed_title`,
  `quirk_feat_list_split_handles_commas_ampersands_parens_and_empties`,
  `quirk_feat_merge_dedupes_case_insensitively_preserving_order`.

### P2 — Filename sanitizing (`src/utils/filename.ts` + `filename.test.ts`)

Kept. Implementation: `crates/tuneport-core/src/filename.rs::sanitize_track_filename`.

- TS parity cases (`crates/tuneport-core/src/filename.rs`):
  `ts_removes_filesystem_illegal_characters`,
  `ts_replaces_ampersand_with_and`,
  `ts_strips_youtube_metadata_in_brackets_parens`,
  `ts_strips_lyrics_suffix_with_dash`,
  `ts_handles_multiple_metadata_suffixes`,
  `ts_preserves_normal_text`,
  `ts_replaces_single_quotes_regex_character_class`,
  `ts_trims_whitespace`,
  `ts_removes_trailing_dots`,
  `ts_collapses_multiple_spaces_into_one`,
  `ts_removes_all_illegal_chars_backslash_slash_colon_asterisk_question_angle_brackets_pipe`,
  `ts_strips_audio_metadata_suffix`,
  `ts_strips_visualizer_metadata`,
  `ts_strips_dash_separated_official_video_suffix`,
  `ts_handles_4k_8k_metadata`,
  `ts_is_case_insensitive_when_stripping_metadata`,
  `ts_handles_empty_string`.
- Dedicated quirks and sanitizer order (`crates/tuneport-core/src/filename.rs`):
  `quirk_sanitizer_order_illegal_chars_before_metadata`,
  `quirk_sanitizer_order_trailing_dots_last`,
  `quirk_sanitizer_preserves_apostrophes_and_skips_noop_quote_replace`,
  `quirk_sanitizer_strips_all_bracket_metadata_keywords`,
  `quirk_sanitizer_strips_all_dash_metadata_keywords_and_unicode_dashes`,
  `quirk_sanitizer_uses_js_whitespace_set`.

### P3 — MP3 filename shape `"{artists} - {title}.mp3"` + artist prefix

Kept. Implementation: `crates/tuneport-core/src/filename.rs::build_mp3_filename`.

- Unit tests (`crates/tuneport-core/src/filename.rs`):
  `build_mp3_filename_with_artists`,
  `build_mp3_filename_without_artist_prefix`,
  `build_mp3_filename_defaults_to_including_artists`,
  `build_mp3_filename_falls_back_to_single_artist`,
  `build_mp3_filename_strips_metadata_through_full_builder`,
  `build_mp3_filename_extracts_featured_artists`,
  `build_mp3_filename_drops_empty_sanitized_artists`.
- End-to-end evidence:
  - `crates/tuneport-core/tests/queue_e2e.rs::queue_executor_real_youtube_download_end_to_end`
    (`#[ignore]`, real network) proposes through `Queue`, runs the real
    executor, and asserts the file lands at `music_dir/jawed - Me at the zoo.mp3`.
    Recorded output: `specs/05-queue.md` M3b validation record
    (`filename="jawed - Me at the zoo.mp3"`).
  - `crates/tuneport-app/tests/e2e_flow.rs::scripted_headless_flow_select_match_queue_complete`
    (`#[ignore]`, real network) asserts the queued job filename
    `Rick Astley - Never Gonna Give You Up.mp3` and completed file path.
  - Additional filename-collision suffix behavior (` ({video_id})`) is covered
    by queue gate tests `filename_collisions_between_different_videos_get_video_id_suffix`,
    `filename_collisions_within_same_batch_get_suffix`, and
    `collision_suffix_filename_is_used_for_destination_and_completion`
    (`crates/tuneport-core/tests/queue.rs`, `tests/executor.rs`).

### P4 — Match query construction incl. `autogenerated` suffix (`youtubeService.ts`)

Kept: `"{primary_artist} {track_name} {suffix}"` with suffix from
`config.match_query_suffix`, default `"autogenerated"`. Implementation:
`crates/tuneport-core/src/matching.rs::build_match_query`, `Config` in
`crates/tuneport-core/src/config.rs`.

- Unit tests (`crates/tuneport-core/src/matching.rs`):
  `match_query_uses_primary_artist_track_name_and_default_autogenerated_suffix`,
  `match_query_uses_custom_suffix`,
  `match_query_handles_empty_artist_and_blank_suffix_gracefully`,
  `match_query_trims_components_without_collapsing_internal_spaces`,
  `match_options_defaults_match_spec_config_defaults`.
- Config default test (`crates/tuneport-core/src/config.rs`):
  `defaults_match_spec_values_and_queue_defaults`.
- Live evidence: `crates/tuneport-core/tests/matching_real_library.rs::real_liked_songs_first_page_auto_match_classifies_every_track`
  (`#[ignore]`) ran with the preserved `"autogenerated"` suffix; recorded in
  `specs/03-matching.md` validation record (2026-12-19): 37/41 auto-accepts,
  candidates 92–97 confidence and "Topic" channels; suffix kept unchanged, no
  owner approval requested.

### P5 — Duration confidence formula (0–100, 10% relative tolerance)

Kept exact port of `calculateDurationConfidence`. Implementation:
`crates/tuneport-core/src/matching.rs::duration_confidence`.

- TS vector tests (`crates/tuneport-core/src/matching.rs`):
  `ts_calculate_duration_confidence_returns_100_for_exact_duration_match`,
  `ts_calculate_duration_confidence_returns_100_for_match_within_rounding_ms_truncation`,
  `ts_calculate_duration_confidence_returns_high_confidence_for_close_durations`,
  `ts_calculate_duration_confidence_returns_0_for_wildly_different_durations`,
  `ts_calculate_duration_confidence_returns_100_when_both_durations_are_zero`,
  `ts_calculate_duration_confidence_returns_0_when_one_duration_is_zero_and_other_is_not`,
  `ts_calculate_duration_confidence_returns_0_when_spotify_is_zero_and_youtube_is_nonzero`,
  `ts_calculate_duration_confidence_decreases_linearly_as_difference_grows_within_tolerance`,
  `ts_calculate_duration_confidence_clamps_result_between_0_and_100`,
  `duration_confidence_rounds_to_nearest_percent_like_math_round_display`.
- Missing-duration and ranking tests (`crates/tuneport-core/src/matching.rs`):
  `score_search_results_scores_missing_duration_as_zero_and_ranks_cross_candidate`,
  `missing_candidate_duration_scores_confidence_0_and_is_not_skipped`,
  `rank_candidates_sorts_by_confidence_descending_and_keeps_tie_order`,
  `rank_candidates_orders_some_above_none_and_keeps_none_order`,
  `rank_candidates_property_preserves_relative_order_on_ties`.
- Live evidence: `real_liked_songs_first_page_auto_match_classifies_every_track`
  (`#[ignore]`) verified ranking/classification consistency over a real
  liked-songs page (`specs/03-matching.md` validation record; 203 candidates,
  0 missing durations, 0 panics).

### P6 — Explicit/clean keyword heuristics (`youtubeService.ts`)

Kept excluding the two `madeForKids` cases (documented dropped parity below).
Implementation: `is_youtube_content_explicit`, `is_youtube_content_clean` in
`crates/tuneport-core/src/matching.rs`.

- Explicit tests (`crates/tuneport-core/src/matching.rs`):
  `ts_is_explicit_returns_false_for_normal_title_without_explicit_keyword`,
  `ts_is_explicit_returns_true_when_title_contains_explicit`,
  `ts_is_explicit_is_case_insensitive_for_explicit_keyword`.
- Clean tests (`crates/tuneport-core/src/matching.rs`):
  `ts_is_clean_returns_false_for_normal_title_without_clean_keywords`,
  `ts_is_clean_returns_true_when_title_contains_clean`,
  `ts_is_clean_returns_true_when_title_contains_censored`,
  `ts_is_clean_returns_true_when_title_contains_radio_edit`,
  `ts_is_clean_returns_true_when_title_contains_tv_edit`,
  `ts_is_clean_returns_true_when_channel_contains_clean`,
  `ts_is_clean_returns_true_when_channel_contains_radio`,
  `ts_is_clean_returns_true_when_channel_contains_tv`,
  `ts_is_clean_is_case_insensitive_for_channel_keywords`,
  `ts_is_clean_handles_missing_channel_as_empty`.
- Combined/mapping tests (`crates/tuneport-core/src/matching.rs`):
  `explicit_and_clean_flags_are_independent`,
  `search_result_converts_to_match_candidate_with_unscored_confidence_and_flags`,
  `search_result_conversion_handles_missing_channel_duration_and_thumbnail`.
- Added (not a parity loss): auto-match suggestion classification tests
  `auto_match_accepts_best_candidate_at_floor_boundary`,
  `auto_match_marks_below_floor_as_needs_review_with_ranked_candidates`,
  `auto_match_with_no_candidates_or_missing_confidence_needs_review`,
  `auto_match_floor_is_configurable_and_inclusive` (suggestions only, never
  queues by itself; `specs/03-matching.md` Part C).

### P7 — Spotify browse: liked songs + playlists, paginated, `liked_songs` virtual first

Kept. Implementation: `crates/tuneport-core/src/spotify/library.rs`
(`SpotifyClient::collections`, `liked_tracks`, `playlist_tracks`,
`collection_tracks`) with authenticated client/token lifecycle in
`spotify/client.rs`, `spotify/oauth.rs`, `spotify/token_store.rs`,
`spotify/callback.rs`, `spotify/pkce.rs`.

- Library mapping and paging tests (`crates/tuneport-core/src/spotify/library.rs`):
  `collections_page_maps_fixture_with_liked_songs_first`,
  `collections_page_forwards_offset_and_echoes_paging_and_prepends_liked_songs`,
  `liked_tracks_page_maps_fixture_and_skips_null_local_and_episode_entries`,
  `playlist_tracks_page_maps_fixture_and_skips_null_track_entries`,
  `collection_tracks_dispatches_liked_songs_and_playlist_ids`,
  `invalid_limits_are_rejected_before_any_request`,
  `invalid_playlist_ids_are_rejected_before_any_request`,
  `limit_validation_accepts_one_through_max`,
  `reactive_refresh_on_library_401_retries_once_and_maps_page`,
  `api_error_keeps_endpoint_context_without_response_body`,
  `malformed_playlists_response_maps_to_contextual_decode_error`,
  `malformed_track_entry_maps_to_contextual_shape_error_over_http`,
  `malformed_track_shape_error_is_contextual_and_static_reason_only`,
  `network_error_surfaces_as_http_error_with_endpoint_context`.
  Saved JSON fixtures: `crates/tuneport-core/tests/fixtures/spotify_me_playlists.json`,
  `spotify_me_tracks_probe.json`, `spotify_me_tracks_page.json`,
  `spotify_playlist_tracks.json`.
- OAuth/PKCE/token/store tests (supporting P7):
  `crates/tuneport-core/src/spotify/oauth.rs`:
  `scopes_are_exact_read_only_parity_set`,
  `authorize_url_has_expected_pkce_parameters_and_scopes`,
  `token_exchange_params_debug_redacts_code_and_verifier`,
  `exchange_posts_exact_pkce_form_without_client_secret`,
  `refresh_posts_exact_form_without_client_secret_or_basic_auth`,
  `token_endpoint_error_display_omits_raw_body`;
  `crates/tuneport-core/src/spotify/client.rs`:
  `config_defaults_match_spec`,
  `authorize_flow_exchanges_persists_refresh_token_and_uses_in_memory_access`,
  `authorize_flow_rejects_state_mismatch_before_token_exchange`,
  `proactive_refresh_triggers_below_60s_remaining`,
  `reactive_refresh_on_401_retries_once_and_succeeds`,
  `from_saved_token_missing_requires_reconnect`;
  `crates/tuneport-core/src/spotify/token_store.rs`:
  `default_location_is_under_config_dir_tuneport`,
  `save_and_load_round_trip_with_restrictive_permissions`,
  `overwriting_token_replaces_atomically_and_keeps_permissions`,
  `windows_acl_accepts_local_single_current_user_ace`,
  `windows_acl_accepts_elevated_runner_default_dacl_aces`,
  `windows_acl_rejects_other_principals`,
  `windows_acl_rejects_inherited_aces`;
  `crates/tuneport-core/src/spotify/callback.rs`:
  `loopback_listener_returns_code_over_real_http`,
  `loopback_listener_accepts_exact_registered_redirect_uri`,
  `loopback_listener_rejects_state_mismatch_over_real_http`.
- Real-auth ignored evidence:
  `crates/tuneport-core/tests/spotify_real_auth.rs::real_auth_library_browse_totals_and_pagination_are_consistent`
  (`#[ignore]`, owner-run real Spotify PKCE login, lists collections with
  Liked Songs first, first liked page + second page when needed, first playlist
  page, pagination totals consistent). `specs/04-spotify.md` records the
  validate-first result: PKCE accepted by Spotify's token endpoint (HTTP 200,
  no `client_secret`); confidential fallback not needed.
- MCP contract and live session:
  `crates/tuneport-mcp/src/tests/contract.rs::real_rmcp_client_calls_every_tool_and_responses_match_spec_shapes`
  (all seven tools, `list_collections` Liked Songs first, paging shapes);
  `crates/tuneport-mcp/tests/real_mcp_session.rs::real_mcp_client_session_with_live_spotify_and_youtube`
  (`#[ignore]`, live `list_collections` asserts `liked_songs` appears first
  exactly once and playlists follow).
- UI scene test:
  `crates/tuneport-app/src/scenes.rs::library_connected_scene_has_paginated_collections_with_liked_songs_first_and_seeded_art`
  and `collection_tracks_scene_is_a_real_liked_songs_page_with_active_track`.
- Deliberate shape notes (documented in `specs/04-spotify.md`): missing
  playlist owner/art map to `None` (no placeholder fallback strings; fixture
  case in `collections_page_maps_fixture_with_liked_songs_first`); entries
  with null `track`, local tracks, or non-track episodes are skipped rather
  than failing the page. Limits enforced in core: Liked Songs `1..=50`,
  playlists page `1..=50`, playlist tracks `1..=100` (`limit_validation_accepts_one_through_max`).

### P8 — Audio path: best audio → 320 kbps MP3, thumbnail embedded as cover art

Kept and improved (cover-art embedding was the agreed new improvement).
Implementation: `crates/tuneport-core/src/youtube.rs::Youtube::download_mp3`
(selects best audio source, transcodes once via managed ffmpeg to 320 kbps
MP3, adds title/artist metadata, embeds best thumbnail as ID3 APIC cover art
best-effort; no fabricated progress for transcode/embed steps).

- Network tests (`crates/tuneport-core/tests/youtube_network.rs`):
  - `download_mp3_writes_valid_mp3_at_requested_path_with_progress`
    (`#[ignore]`, real network) asserts the file lands at the exact requested
    absolute destination, size > 10 KB, MPEG-1 Layer III frame header at
    **320 kbps**, ID3 `APIC` cover art, `TIT2` title and `TPE1` artist frames,
    and ≥1 in-range progress callback.
  - `mp3_frame_parser_recognizes_mpeg1_layer3_320k_after_id3v2` (regular unit
    test of the frame parser used by network test and queue e2e).
  - `id3_parser_finds_frames_in_id3v24_tag` (regular unit test of the ID3
    frame parser).
  - Supporting real-network tests in the same file:
    `search_me_at_the_zoo_returns_available_results_with_durations`,
    `resolve_bare_id_returns_video`,
    `second_client_construction_reuses_binaries_without_downloading`
    (`#[ignore]`).
  - Recorded M1e validation evidence (`specs/02-youtube.md` validation record
    2026-12-19): `me-at-the-zoo.mp3` 786,149 bytes, MPEG-1 Layer III 320 kbps
    / 44100 Hz, `cover_art_apic=true`, title/artist frames present,
    `progress_callbacks=4`; ffmpeg inspection shows `320 kb/s` audio stream
    and attached `Video: mjpeg` cover art (`Cover (front)`), metadata title
    `Me at the zoo` / artist `jawed`. M1d's earlier 192 kbps observation was
    the crate default and is superseded by the owner decision of 2026-12-19
    recorded in `specs/02-youtube.md` (Quality decision).
- Queue end-to-end (`crates/tuneport-core/tests/queue_e2e.rs`):
  `queue_executor_real_youtube_download_end_to_end` (`#[ignore]`) asserts the
  downloaded MP3 has a 320 kbps MPEG-1 Layer III frame header, size > 10 KB,
  monotonic throttled progress events ending at 100, and complete audit rows.
  Recorded M3b evidence (`specs/05-queue.md` validation record 2026-12-19):
  `bytes=786149; bitrate_kbps=320; progress_events=[2, 100]`.
- UI scripted flow (`crates/tuneport-app/tests/e2e_flow.rs`):
  `scripted_headless_flow_select_match_queue_complete` (`#[ignore]`, real
  network) drives select → match → queue → complete and verifies the MP3
  exists under the temp music directory.

## Documented drops and parity losses

Charter `Dropped` (`specs/00-charter.md`) plus known documented losses
(`specs/08-testing.md`):

| Dropped behavior | Replacement / current state | Reason & citation | Tests / evidence |
| --- | --- | --- | --- |
| Redis/BullMQ queueing (`src/server/queue`) | In-process `Queue` + `Executor` with FIFO dispatch and configurable concurrency, persisted in SQLite WAL (`crates/tuneport-core/src/{queue,executor,store}.rs`) | Charter drop: single user, in-process queue suffices (`specs/00-charter.md`, `specs/01-architecture.md`, `specs/05-queue.md`) | `tests/queue.rs` (gates, recovery, audit, rate-cap hook, e.g. `defaults_match_spec_guardrail_values`, `batch_over_limit_six_items_all_pending_approval_atomically`, `rate_cap_query_hook_counts_started_jobs_since_timestamp`), `tests/executor.rs` (`rate_cap_keeps_excess_jobs_queued_and_shows_waiting_status_until_window_frees`, `concurrency_caps_in_flight_at_configured_limit_and_preserves_fifo_start_order`) |
| Redis MP3 blob store + 1-hour TTL (base64 `/api/download/:id`) | Permanent MP3 files written directly into the configured `music_dir`; job/output rows in SQLite | Charter drop + `specs/08-testing.md` known loss: desktop app writes real files to a music folder (`specs/00-charter.md`) | `download_mp3_writes_valid_mp3_at_requested_path_with_progress`, `queue_executor_real_youtube_download_end_to_end` (ignored, recorded in `specs/02`/`05`) |
| Redis YouTube search cache | No cache: yt-dlp search per match/agent call; library data fetched from Spotify on browse | Consequence of dropping Redis (`specs/00-charter.md`; architecture: SQLite only, no other services in `specs/01-architecture.md`) | No parity test required (dropped); live search covered by `youtube_network` ignored tests and `matching_real_library` (`specs/03` record) |
| next-auth multi-user authentication | Single-user app: local Spotify OAuth PKCE loopback flow, refresh token in `{config_dir}/tuneport/spotify_token.json` (restrictive permissions), no user accounts/sessions | Charter drop: single user (`specs/00-charter.md`, `specs/04-spotify.md`, `specs/01-architecture.md` secrets) | `authorize_flow_exchanges_persists_refresh_token_and_uses_in_memory_access`, `save_and_load_round_trip_with_restrictive_permissions`, `windows_acl_*` tests; no token in MCP output (`crates/tuneport-mcp/src/error.rs::token_store_errors_never_expose_paths_or_secrets`, `tests/real_mcp_session.rs` ignored) |
| Docker as the primary story | Removed: `Dockerfile`, `docker-compose.yml`, `.dockerignore` deleted at M7; remains optional non-goal. A desktop GUI is not a container service | Charter drop: remains optional, non-goal (`specs/00-charter.md`); M7 retired the Next.js container assets | No runtime test (dropped); `cargo test --workspace`/CI cover the desktop binary |
| YouTube Data API key / API search | yt-dlp crate search without an API key; no external YouTube API usage | Charter drop: search via yt-dlp extractor (`specs/00-charter.md`, `specs/02-youtube.md` validate-first: search works without cookies) | `search_me_at_the_zoo_returns_available_results_with_durations` (ignored, `specs/02` M1d/M1e records); no `YOUTUBE_API_KEY` in `crates/` |
| Fake progress milestones (polled every 2s in TS widget) | Real progress fractions from yt-dlp download callback, throttled to whole-percent writes/broadcast; no fabricated intermediate ticks | Charter drop: real progress events available (`specs/00-charter.md`, `specs/05-queue.md` Progress, `specs/08-testing.md` known loss) | `tests/executor.rs::progress_throttles_whole_percent_deduplicates_and_broadcasts_from_worker_thread`, `progress_without_callbacks_has_no_fabricated_intermediate_ticks`; `download_mp3_...progress` |
| Dark/light theme toggle | Single fixed theme (quiet surfaces, one accent; `crates/tuneport-app/src/theme.rs`) | Charter drop: app ships one theme (`specs/00-charter.md`, `specs/07-ui.md` Out of scope: light/dark toggle) | UI scenes/snapshots (no parity test; feature dropped) |
| `madeForKids` / `selfDeclaredMadeForKids` clean & explicit signals | Explicit/clean heuristics from title/channel keywords only | Charter drop: not available from yt-dlp search results (`specs/00-charter.md`, `specs/03-matching.md` Part B, `specs/08-testing.md` known loss; comments in `matching.rs` name the two dropped TS cases) | Remaining P6 cases listed above; dropped cases intentionally absent |
| Search view counts in match results | Match candidates expose video id, title, channel, duration, confidence, flags, thumbnail only | Charter drop: not available from yt-dlp search results (`specs/00-charter.md`, `specs/08-testing.md` known loss) | No parity test (field dropped; `SearchResult`/`MatchCandidate` shapes in `crates/tuneport-core/src/{youtube,model}.rs`) |

## Other deliberate replacements and deviations

| Area | Decision / deviation | Where documented | Tests |
| --- | --- | --- | --- |
| Spotify auth | Authorization Code with **PKCE**, no client secret; fixed loopback redirect URI `http://127.0.0.1:8765/callback` (Spotify dashboard requires exact registered URI, so ephemeral ports are not viable) | `specs/04-spotify.md` OAuth flow + validate-first result (PKCE accepted HTTP 200; confidential fallback not needed) | OAuth/client/callback/token tests listed under P7; `tests/spotify_real_auth.rs` (ignored) |
| Spotify missing fields | Playlist `owner`/`art` stay `None` when missing (no fallback placeholder strings); first image URL for art; null/local/episode/non-track entries skipped rather than failing | `specs/04-spotify.md` Library API + mapping; code comments in `spotify/library.rs` | `collections_page_maps_fixture_with_liked_songs_first`, `liked_tracks_page_maps_fixture_and_skips_null_local_and_episode_entries`, `playlist_tracks_page_maps_fixture_and_skips_null_track_entries` |
| Page sizes / limits | Core validates `1..=50` Liked Songs, `1..=50` collections page, `1..=100` playlist tracks; UI requests 12 collections / 25 tracks per page; MCP `list_tracks` 1..=50, `list_collections` fetches all playlist pages and dedupes Liked Songs first; `match_track`/`search_youtube` 1..=15; match flow default search limit 5 (spec fixes no limit) | `specs/04-spotify.md`; `specs/06-mcp.md`; `specs/03-matching.md` Part B; constants in `spotify/library.rs`, `matching.rs` (`DEFAULT_MATCH_SEARCH_LIMIT`), `app/backend.rs`, `tuneport-mcp/wire.rs` | `limit_validation_accepts_one_through_max`, `invalid_limits_are_rejected_before_any_request`, `match_options_defaults_match_spec_config_defaults`, MCP schema/gate tests |
| MP3 bitrate | **320 kbps** (or max) per owner decision 2026-12-19, superseding the M1d 192 kbps crate default; implemented via crate `PostProcessConfig.audio_bitrate("320k")` from best source audio | `specs/02-youtube.md` Quality decision + M1e validation record | P8 tests listed above (`youtube_network`, `queue_e2e`) |
| MCP transport | Streamable HTTP served inside the app process on loopback (`rmcp`); no stdio subcommand fallback; port `0` auto-assigns and persists; no auth token in v1 (loopback bind is the boundary); exactly 7 tools, no approve/reject tool; MCP sees a `QueueFacade` without approve/reject | `specs/06-mcp.md` Transport/Tools; charter decisions 5 and 8; `specs/01-architecture.md` | `tests/spike_streamable_http.rs::rmcp_streamable_http_round_trip_works_between_rmcp_client_and_server`, `tuneport-mcp/src/tests/schema.rs::tool_registry_exact_set_no_approve_reject_and_schemas_match_spec`, `tuneport-mcp/src/tests/gate.rs::server_binds_loopback_only_and_returns_actual_assigned_port`, `queue_downloads_six_items_all_pending_approval_with_agent_audit_rows`, `get_limits_reflects_live_config_changes_without_restarting_server`, `tuneport-app/tests/mcp_approval_inbox.rs::mcp_six_item_agent_batch_appears_in_the_ui_approval_inbox` |
| Legacy YouTube→MP3 web mode | No separate standalone search/paste-URL screen in the desktop UI; raw YouTube search is available to agents through MCP `search_youtube`, and all downloads flow through the shared proposal gate/queue. Library match is the primary human flow | `specs/00-charter.md` (Added: MCP, library store, auto-match, approval queue); `specs/07-ui.md` Functional needs; `specs/06-mcp.md` tools | `real_rmcp_client_calls_every_tool_and_responses_match_spec_shapes`, `search_youtube` cases in `tests/real_mcp_session.rs` (ignored); UI scene tests |
| Added behavior (not parity loss) | Permanent on-disk library, auto-match with confidence floor, approval inbox + audit log, SQLite persistence/startup recovery, real concurrency/rate cap, MCP agent interface | `specs/00-charter.md` Added; `specs/03-matching.md` Part C; `specs/05-queue.md`; `specs/06-mcp.md`; `specs/07-ui.md` | Full suites `tests/queue.rs`, `tests/executor.rs`, `matching.rs`, `tuneport-mcp` tests, `tuneport-app` scene tests |

No kept parity behavior listed above lacks a named test. Dropped items are
intentional and cited to the charter; the M7 PR requests owner sign-off on
this parity record together with the TS/Node/Docker retirement and README
rewrite.
