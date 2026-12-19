//! Settings screen scaffold. M6a renders a read-only summary of the live
//! core `Config`; M6b adds editable fields, save/reconfigure wiring, Spotify
//! connect controls, yt-dlp binary status/update, and the MCP endpoint.

use rune::{El, col, el, row, text};
use rune_kit::{Divider, Kit};

use crate::state::AppState;
use crate::theme;

pub fn view(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let spotify_client_id = if state.config.spotify_client_id.trim().is_empty() {
        "Not set".to_owned()
    } else {
        state.config.spotify_client_id.clone()
    };
    let rows: [(&str, String); 9] = [
        ("Music folder", state.config.music_dir.display().to_string()),
        (
            "Confidence floor",
            format!("{} / 100", state.config.confidence_floor),
        ),
        (
            "Auto-queue batch limit",
            format!("{} tracks", state.config.max_auto_batch),
        ),
        (
            "Hourly download cap",
            format!("{} / hour", state.config.hourly_download_cap),
        ),
        (
            "Parallel downloads",
            state.config.concurrent_downloads.to_string(),
        ),
        (
            "Match query suffix",
            format!("\"{}\"", state.config.match_query_suffix),
        ),
        ("Spotify client ID", spotify_client_id),
        (
            "Spotify redirect URI",
            state.config.spotify_redirect_uri.clone(),
        ),
        (
            "MCP port",
            if state.config.mcp_port == 0 {
                "Auto (first run)".to_owned()
            } else {
                state.config.mcp_port.to_string()
            },
        ),
    ];

    let mut table = col()
        .key("settings-table")
        .w_full()
        .mt(24.0)
        .radius(k.radius.md)
        .fill(c.layer_02)
        .border(1.0, c.border_muted);
    for (index, (label, value)) in rows.iter().enumerate() {
        if index > 0 {
            table = table.child(Divider::horizontal().build(k));
        }
        table = table.child(
            row()
                .key(format!("setting-{index}"))
                .w_full()
                .gap(16.0)
                .center_y()
                .py(10.0)
                .px(14.0)
                .child(
                    text(*label)
                        .key("setting-label")
                        .font(k.ty.ui)
                        .color(c.text_muted)
                        .w(196.0),
                )
                .child(
                    text(value.clone())
                        .key("setting-value")
                        .font(k.ty.mono)
                        .color(c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        );
    }

    col()
        .key("settings")
        .w_full()
        .h_full()
        .px(48.0)
        .py(40.0)
        .items_center()
        .child(
            col()
                .key("settings-content")
                .w_full()
                .max_w(820.0)
                .child(
                    row()
                        .key("settings-eyebrow")
                        .gap(10.0)
                        .center_y()
                        .child(
                            el().key("settings-rule")
                                .w(22.0)
                                .h(2.0)
                                .radius(1.0)
                                .fill(c.bg_accent),
                        )
                        .child(
                            text("CONFIG.TOML")
                                .font(theme::eyebrow())
                                .color(c.text_muted),
                        ),
                )
                .child(
                    text("Settings")
                        .key("settings-heading")
                        .font(theme::display())
                        .color(c.text_base)
                        .mt(14.0),
                )
                .child(
                    text("Values shown here come from the core configuration.")
                        .key("settings-subtitle")
                        .font(theme::body_lg())
                        .color(c.text_muted)
                        .wrap()
                        .mt(8.0),
                )
                .child(table),
        )
}
