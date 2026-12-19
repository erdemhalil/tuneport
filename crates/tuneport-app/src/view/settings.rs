//! Settings screen (`specs/07-ui.md`): editable config values, Spotify
//! connection, managed yt-dlp/ffmpeg status with update check, and the live
//! MCP endpoint. The UI only parses draft text; validation, persistence, and
//! live application belong to the backend + `tuneport-core`.

use rune::{El, ScrollSpec, col, el, icon, row, text};
use rune_kit::glyphs;
use rune_kit::{Badge, BadgeVariant, ControlSize, Divider, Field, Kit, Loader, TextInput};
use tuneport_core::BinaryStatus;

use crate::state::{AppState, SpotifyState, Toast, YoutubeUiState};
use crate::theme;

use super::{PAGE_PAD_X, PAGE_PAD_Y, eyebrow, primary_button, secondary_button};

pub fn view(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let dirty = state.settings.is_dirty(&state.config);
    let (status_text, status_color) = if state.settings.saving {
        ("Saving…", c.text_muted)
    } else if dirty {
        ("Unsaved changes", c.text_accent)
    } else {
        ("Saved", c.text_muted)
    };
    let header = row()
        .key("settings-header-row")
        .w_full()
        .justify_between()
        .center_y()
        .gap(16.0)
        .child(
            col()
                .key("settings-header")
                .grow(1.0)
                .min_w(0.0)
                .child(eyebrow("Config.toml", k))
                .child(
                    text("Settings")
                        .key("settings-heading")
                        .font(theme::display())
                        .color(c.text_base)
                        .mt(6.0),
                )
                .child(
                    text("Saved to config.toml and applied to the running queue and MCP endpoint.")
                        .key("settings-subtitle")
                        .font(theme::body_lg())
                        .color(c.text_muted)
                        .wrap()
                        .mt(2.0),
                ),
        )
        .child(
            row()
                .key("settings-save-cluster")
                .gap(10.0)
                .shrink()
                .center_y()
                .child(
                    text(status_text)
                        .key("settings-dirty-status")
                        .font(k.ty.small)
                        .color(status_color),
                )
                .child(
                    primary_button("Save changes", k)
                        .control_size(ControlSize::Small)
                        .disabled(!dirty || state.settings.saving)
                        .on_press(|state: &mut AppState, _tx: &mut rune::Tx| {
                            state.submit_settings()
                        })
                        .build(k)
                        .key("settings-save"),
                ),
        );

    let form = col()
        .key("settings-form")
        .w_full()
        .gap(10.0)
        .mt(10.0)
        .child(downloads_section(state, k))
        .child(Divider::horizontal().build(k))
        .child(spotify_section(state, k))
        .child(Divider::horizontal().build(k))
        .child(youtube_section(state, k))
        .child(Divider::horizontal().build(k))
        .child(mcp_section(state, k));

    let scroll = col()
        .key("settings-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(form);

    col()
        .key("settings")
        .w_full()
        .h_full()
        .px(PAGE_PAD_X)
        .py(PAGE_PAD_Y)
        .child(
            col()
                .key("settings-content")
                .w_full()
                .max_w(860.0)
                .h_full()
                .child(header)
                .child(scroll),
        )
}

fn section_label(label: &str, k: &Kit) -> El {
    text(label.to_uppercase())
        .key("section-label")
        .font(theme::eyebrow())
        .color(k.c.text_muted)
}

fn field_error<'a>(state: &'a AppState, field: &str) -> Option<&'a str> {
    if state.settings.invalid_field.as_deref() == Some(field) {
        state.settings.field_error.as_deref()
    } else {
        None
    }
}

fn setting_input(
    edit: &rune::TextEdit,
    label: &str,
    placeholder: &str,
    field: &'static str,
    invalid: bool,
    accessor: fn(&mut AppState) -> &mut rune::TextEdit,
) -> TextInput {
    TextInput::new(edit)
        .label(label)
        .placeholder(placeholder)
        .width(None)
        .invalid(invalid)
        .on_edit(move |state: &mut AppState| accessor(state))
        .on_change(move |state: &mut AppState, _tx: &mut rune::Tx| {
            if state.settings.invalid_field.as_deref() == Some(field) {
                state.settings.invalid_field = None;
                state.settings.field_error = None;
            }
        })
}

fn field_box(label: &str, control: El, error: Option<&str>, k: &Kit) -> El {
    Field::new()
        .label(label)
        .control(control)
        .error_opt(error)
        .build(k)
}

fn downloads_section(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let floor_error = field_error(state, "confidence_floor");
    let batch_error = field_error(state, "max_auto_batch");
    let cap_error = field_error(state, "hourly_download_cap");
    let parallel_error = field_error(state, "concurrent_downloads");
    let suffix_error = field_error(state, "match_query_suffix");

    col()
        .key("settings-downloads")
        .w_full()
        .gap(6.0)
        .child(section_label("Downloads", k))
        .child(field_box(
            "Music folder",
            setting_input(
                &state.settings.music_dir,
                "Music folder",
                r"C:\Users\you\Music\Tuneport",
                "music_dir",
                field_error(state, "music_dir").is_some(),
                |state| &mut state.settings.music_dir,
            )
            .build(k),
            field_error(state, "music_dir"),
            k,
        ))
        .child(
            row()
                .key("settings-row-numbers")
                .w_full()
                .gap(14.0)
                .items_start()
                .child(
                    col()
                        .key("field-confidence-floor")
                        .grow(1.0)
                        .min_w(0.0)
                        .child(field_box(
                            "Confidence floor (0–100)",
                            setting_input(
                                &state.settings.confidence_floor,
                                "Confidence floor",
                                "60",
                                "confidence_floor",
                                floor_error.is_some(),
                                |state| &mut state.settings.confidence_floor,
                            )
                            .build(k),
                            floor_error,
                            k,
                        )),
                )
                .child(
                    col()
                        .key("field-max-auto-batch")
                        .grow(1.0)
                        .min_w(0.0)
                        .child(field_box(
                            "Auto-queue batch limit",
                            setting_input(
                                &state.settings.max_auto_batch,
                                "Auto-queue batch limit",
                                "5",
                                "max_auto_batch",
                                batch_error.is_some(),
                                |state| &mut state.settings.max_auto_batch,
                            )
                            .build(k),
                            batch_error,
                            k,
                        )),
                )
                .child(
                    col()
                        .key("field-hourly-download-cap")
                        .grow(1.0)
                        .min_w(0.0)
                        .child(field_box(
                            "Hourly download cap",
                            setting_input(
                                &state.settings.hourly_download_cap,
                                "Hourly download cap",
                                "50",
                                "hourly_download_cap",
                                cap_error.is_some(),
                                |state| &mut state.settings.hourly_download_cap,
                            )
                            .build(k),
                            cap_error,
                            k,
                        )),
                ),
        )
        .child(
            row()
                .key("settings-row-runtime")
                .w_full()
                .gap(14.0)
                .items_start()
                .child(
                    col()
                        .key("field-concurrent-downloads")
                        .grow(1.0)
                        .min_w(0.0)
                        .child(field_box(
                            "Parallel downloads",
                            setting_input(
                                &state.settings.concurrent_downloads,
                                "Parallel downloads",
                                "2",
                                "concurrent_downloads",
                                parallel_error.is_some(),
                                |state| &mut state.settings.concurrent_downloads,
                            )
                            .build(k),
                            parallel_error,
                            k,
                        )),
                )
                .child(
                    col()
                        .key("field-match-query-suffix")
                        .grow(1.0)
                        .min_w(0.0)
                        .child(field_box(
                            "Match query suffix",
                            setting_input(
                                &state.settings.match_query_suffix,
                                "Match query suffix",
                                "autogenerated",
                                "match_query_suffix",
                                suffix_error.is_some(),
                                |state| &mut state.settings.match_query_suffix,
                            )
                            .build(k),
                            suffix_error,
                            k,
                        )),
                )
                .child(
                    col()
                        .key("settings-runtime-caption")
                        .grow(1.0)
                        .min_w(0.0)
                        .pt(20.0)
                        .child(
                            text("Batches over the limit and candidates below the floor wait in the approval inbox. The hourly cap is checked from real download starts.")
                                .key("runtime-caption")
                                .font(k.ty.small)
                                .color(c.text_muted)
                                .wrap(),
                        ),
                ),
        )
}

fn spotify_section(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let (dot, status, caption) = match state.spotify {
        SpotifyState::NotConnected => (
            c.text_muted,
            "Not connected",
            "Connect with your Spotify client ID to browse Liked Songs and playlists.",
        ),
        SpotifyState::Connecting => (
            c.bg_accent,
            "Waiting for browser…",
            "Finish signing in with Spotify in the browser window that just opened.",
        ),
        SpotifyState::Connected => (
            c.success.icon,
            "Connected",
            "Read-only library access (PKCE); tokens stay in the local token file and never appear in MCP output.",
        ),
    };
    let dirty = state.settings.is_dirty(&state.config);
    let connecting = state.spotify == SpotifyState::Connecting;

    let mut status_row = row()
        .key("spotify-status-row")
        .w_full()
        .justify_between()
        .center_y()
        .gap(14.0)
        .child(
            row()
                .key("spotify-status-copy")
                .gap(10.0)
                .center_y()
                .grow(1.0)
                .min_w(0.0)
                .child(el().key("spotify-dot").size(8.0, 8.0).radius(4.0).fill(dot))
                .child(
                    col()
                        .key("spotify-status-text")
                        .gap(1.0)
                        .min_w(0.0)
                        .child(
                            text(status.to_owned())
                                .key("spotify-status-label")
                                .font(k.ty.ui_medium)
                                .color(c.text_base),
                        )
                        .child(
                            text(caption.to_owned())
                                .key("spotify-status-caption")
                                .font(k.ty.small)
                                .color(c.text_muted)
                                .truncate(),
                        ),
                ),
        );

    let connect_button = if connecting {
        primary_button("Waiting for browser…", k)
            .control_size(ControlSize::Small)
            .disabled(true)
            .build(k)
            .key("settings-connect-spotify")
    } else if state.spotify == SpotifyState::Connected {
        secondary_button("Reconnect Spotify", k)
            .on_press(|state: &mut AppState, _tx: &mut rune::Tx| {
                state.connect_spotify_from_settings()
            })
            .build(k)
            .key("settings-connect-spotify")
    } else {
        primary_button("Connect Spotify", k)
            .control_size(ControlSize::Small)
            .on_press(|state: &mut AppState, _tx: &mut rune::Tx| {
                state.connect_spotify_from_settings()
            })
            .build(k)
            .key("settings-connect-spotify")
    };
    status_row = status_row.child(connect_button);

    let mut section = col()
        .key("settings-spotify")
        .w_full()
        .gap(6.0)
        .child(section_label("Spotify", k))
        .child(status_row);
    if dirty {
        section = section.child(
            text("Save changes before connecting Spotify — the saved client ID and redirect URI are used.")
                .key("spotify-dirty-hint")
                .font(k.ty.small)
                .color(c.warning.fg)
                .wrap(),
        );
    }
    section.child(
        row()
            .key("spotify-fields")
            .w_full()
            .gap(14.0)
            .items_start()
            .child(
                col()
                    .key("field-spotify-client-id")
                    .grow(1.0)
                    .min_w(0.0)
                    .child(field_box(
                        "Spotify client ID",
                        setting_input(
                            &state.settings.spotify_client_id,
                            "Spotify client ID",
                            "Public client ID from your Spotify app",
                            "spotify_client_id",
                            false,
                            |state| &mut state.settings.spotify_client_id,
                        )
                        .build(k),
                        None,
                        k,
                    )),
            )
            .child(
                col()
                    .key("field-spotify-redirect-uri")
                    .grow(1.0)
                    .min_w(0.0)
                    .child(field_box(
                        "Spotify redirect URI",
                        setting_input(
                            &state.settings.spotify_redirect_uri,
                            "Spotify redirect URI",
                            "http://127.0.0.1:8765/callback",
                            "spotify_redirect_uri",
                            false,
                            |state| &mut state.settings.spotify_redirect_uri,
                        )
                        .build(k),
                        None,
                        k,
                    )),
            ),
    )
}

fn youtube_section(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let mut body = col()
        .key("settings-youtube")
        .w_full()
        .gap(6.0)
        .child(section_label("yt-dlp & ffmpeg", k));

    let status: El = match &state.youtube {
        YoutubeUiState::NotStarted => text("Managed binaries are not set up yet.")
            .key("youtube-status")
            .font(k.ty.small)
            .color(c.text_muted),
        YoutubeUiState::Initializing => row()
            .key("youtube-status")
            .gap(8.0)
            .center_y()
            .child(Loader::new().size(14.0).essential(true).build(k))
            .child(
                text("Preparing managed yt-dlp and ffmpeg binaries…")
                    .font(k.ty.small)
                    .color(c.text_muted),
            ),
        YoutubeUiState::Ready(status) => binary_status_line(status, k),
        YoutubeUiState::Failed(error) => col()
            .key("youtube-status")
            .gap(2.0)
            .child(
                row()
                    .key("youtube-failed-heading")
                    .gap(8.0)
                    .center_y()
                    .child(
                        icon(&glyphs::WARNING, 14.0)
                            .color(c.danger.fg)
                            .a11y_hidden(),
                    )
                    .child(
                        text("Managed binaries failed to initialize")
                            .key("youtube-failed-title")
                            .font(k.ty.ui_medium)
                            .color(c.text_base),
                    ),
            )
            .child(
                text(error.message())
                    .key("youtube-failed-message")
                    .font(k.ty.small)
                    .color(c.danger.fg)
                    .wrap(),
            ),
    };

    let ready = matches!(state.youtube, YoutubeUiState::Ready(_));
    let mut actions = row().key("youtube-actions").gap(8.0).shrink().center_y();
    if matches!(state.youtube, YoutubeUiState::Failed(_)) {
        actions = actions.child(
            secondary_button("Retry setup", k)
                .on_press(|state: &mut AppState, _tx: &mut rune::Tx| state.retry_youtube())
                .build(k)
                .key("settings-retry-youtube"),
        );
    }
    let update_label = if state.binaries_updating {
        "Checking…"
    } else {
        "Check for updates"
    };
    actions = actions.child(
        secondary_button(update_label, k)
            .disabled(!ready || state.binaries_updating)
            .on_press(|state: &mut AppState, _tx: &mut rune::Tx| state.check_binary_updates())
            .build(k)
            .key("settings-update-binaries"),
    );

    body = body.child(
        row()
            .key("youtube-row")
            .w_full()
            .justify_between()
            .center_y()
            .gap(14.0)
            .child(
                col()
                    .key("youtube-copy")
                    .grow(1.0)
                    .min_w(0.0)
                    .child(status)
                    .child(
                        text("Managed by the yt-dlp crate's auto-install; never shells out to a PATH binary.")
                            .key("youtube-caption")
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .truncate(),
                    ),
            )
            .child(actions),
    );
    body
}

fn binary_status_line(status: &BinaryStatus, k: &Kit) -> El {
    let c = &k.c;
    let chip = |present: bool| {
        if present {
            Badge::new("Present")
                .variant(BadgeVariant::Success)
                .mono()
                .build(k)
        } else {
            Badge::new("Missing")
                .variant(BadgeVariant::Danger)
                .mono()
                .build(k)
        }
    };
    row()
        .key("youtube-status")
        .gap(8.0)
        .center_y()
        .child(
            text("yt-dlp")
                .key("yt-dlp-label")
                .font(theme::mono_small())
                .color(c.text_base),
        )
        .child(chip(status.yt_dlp_present))
        .child(
            text("ffmpeg")
                .key("ffmpeg-label")
                .font(theme::mono_small())
                .color(c.text_base),
        )
        .child(chip(status.ffmpeg_present))
        .child(
            text(status.binaries_dir.display().to_string())
                .key("binaries-dir")
                .font(theme::mono_small())
                .color(c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

fn mcp_section(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let port_error = field_error(state, "mcp_port");

    let endpoint_block: El = if let Some(endpoint) = &state.mcp.endpoint {
        let endpoint_for_copy = endpoint.clone();
        row()
            .key("mcp-endpoint-row")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                row()
                    .key("mcp-endpoint-box")
                    .grow(1.0)
                    .min_w(0.0)
                    .h(30.0)
                    .px(10.0)
                    .radius(k.radius.md)
                    .fill(c.layer_01)
                    .border(1.0, c.border_muted)
                    .center_y()
                    .child(
                        text(endpoint.clone())
                            .key("mcp-endpoint-url")
                            .font(k.ty.mono)
                            .color(c.text_base)
                            .truncate(),
                    ),
            )
            .child(
                secondary_button("Copy", k)
                    .on_press(move |state: &mut AppState, tx: &mut rune::Tx| {
                        tx.copy(endpoint_for_copy.clone());
                        state.toast = Some(Toast::success("MCP endpoint copied", None));
                    })
                    .build(k)
                    .key("settings-copy-mcp"),
            )
    } else if state.mcp.starting {
        row()
            .key("mcp-endpoint-row")
            .gap(8.0)
            .center_y()
            .child(Loader::new().size(14.0).essential(true).build(k))
            .child(
                text("Starting loopback MCP server…")
                    .key("mcp-endpoint-url")
                    .font(k.ty.small)
                    .color(c.text_muted),
            )
    } else {
        text("MCP server is not running. Save settings to start it on the configured port.")
            .key("mcp-endpoint-url")
            .font(k.ty.small)
            .color(c.text_muted)
            .wrap()
    };

    let mut endpoint_col = col()
        .key("mcp-endpoint-column")
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(
            text("Endpoint URL")
                .key("mcp-endpoint-label")
                .font(k.ty.small_medium)
                .color(c.text_base),
        )
        .child(endpoint_block)
        .child(
            text(
                "Loopback only · paste this into your MCP client config while Tuneport is running.",
            )
            .key("mcp-caption")
            .font(k.ty.small)
            .color(c.text_muted)
            .truncate(),
        );
    if let Some(error) = &state.mcp.error {
        endpoint_col = endpoint_col.child(
            text(format!(
                "{} Save settings to retry, or choose another port.",
                error.message()
            ))
            .key("mcp-error")
            .font(k.ty.small)
            .color(c.danger.fg)
            .wrap(),
        );
    }

    let port_col = col()
        .key("field-mcp-port")
        .w(150.0)
        .shrink()
        .child(field_box(
            "MCP port (0 = auto)",
            setting_input(
                &state.settings.mcp_port,
                "MCP port",
                "0",
                "mcp_port",
                port_error.is_some(),
                |state| &mut state.settings.mcp_port,
            )
            .build(k),
            port_error,
            k,
        ));

    col()
        .key("settings-mcp")
        .w_full()
        .gap(6.0)
        .child(section_label("Agent access (MCP)", k))
        .child(
            row()
                .key("mcp-row")
                .w_full()
                .gap(14.0)
                .items_start()
                .child(endpoint_col)
                .child(port_col),
        )
}
