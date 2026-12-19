//! Library screen: not-connected / empty state, collections shelf, collection
//! tracks page, and the match panel (`specs/07-ui.md` "Functional needs").
//!
//! Views never compute match scores or pick defaults: candidates arrive
//! ranked and classified by `tuneport-core` (`AutoMatchResult`) and the UI
//! only renders the result, lets the human pick, and forwards proposals.

use std::borrow::Cow;

use rune::{Color, Cursor, El, GrowthSpec, ScrollSpec, col, el, icon, row, text};
use rune_kit::glyphs;
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Checkbox, ControlSize, Divider, Kit, Link,
    LinkUnderline, LinkVariant, Loader,
};
use tuneport_core::{
    AutoMatchDecision, AutoMatchResult, Collection, CollectionKind, MatchCandidate, Track,
};

use crate::state::{AppState, MatchState, OpError, Section, SpotifyState};
use crate::theme;

use super::icons;
use super::{
    PAGE_PAD_X, PAGE_PAD_Y, cover, eyebrow, format_duration_ms, primary_button, secondary_button,
};

pub fn view(state: &AppState, k: &Kit) -> El {
    if !state.spotify.is_connected() {
        return disconnected_view(state, k);
    }
    if state.library.selected_collection.is_some() {
        return tracks_view(state, k);
    }
    collections_view(state, k)
}

fn page_header(eyebrow_label: &str, heading: &str, subtitle: &str, k: &Kit) -> El {
    col()
        .key("page-header")
        .w_full()
        .child(eyebrow(eyebrow_label, k))
        .child(
            text(heading.to_owned())
                .key("page-title")
                .font(theme::display())
                .color(k.c.text_base)
                .wrap()
                .mt(12.0),
        )
        .child(
            text(subtitle.to_owned())
                .key("page-subtitle")
                .font(theme::body_lg())
                .color(k.c.text_muted)
                .wrap()
                .mt(6.0),
        )
}

// -------------------------------------------------------------------------
// Not connected / empty library
// -------------------------------------------------------------------------

fn disconnected_view(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let connecting = state.spotify == SpotifyState::Connecting;

    let intro = col()
        .key("library-intro")
        .w(440.0)
        .shrink()
        .child(
            el().key("intro-rule")
                .w(26.0)
                .h(2.0)
                .radius(1.0)
                .fill(c.bg_accent),
        )
        .child(
            text("Your shelf is still empty.")
                .key("headline")
                .font(theme::display())
                .color(c.text_base)
                .wrap()
                .mt(18.0),
        )
        .child(
            text("Connect Spotify and your Liked Songs and playlists land here — ready to match, port, and keep.")
                .key("body")
                .font(theme::body_lg())
                .color(c.text_muted)
                .wrap()
                .mt(10.0),
        )
        .child(
            row()
                .key("actions")
                .gap(10.0)
                .center_y()
                .mt(24.0)
                .child(
                    primary_button("Connect Spotify", k)
                        .control_size(ControlSize::Large)
                        .on_press(|state: &mut AppState, _tx: &mut rune::Tx| {
                            state.connect_spotify()
                        })
                        .build(k)
                        .key("connect-spotify"),
                ),
        );

    let mut intro = intro;
    if connecting {
        intro = intro.child(
            row()
                .key("connecting-note")
                .gap(8.0)
                .center_y()
                .mt(14.0)
                .child(Loader::new().size(14.0).essential(true).build(k))
                .child(
                    text("Finish signing in with Spotify in your browser.")
                        .font(k.ty.small)
                        .color(c.text_muted),
                ),
        );
    } else if state.config.spotify_client_id.trim().is_empty() {
        intro = intro.child(
            row()
                .key("first-run")
                .gap(5.0)
                .center_y()
                .mt(16.0)
                .child(
                    text("First run?")
                        .key("first-run-label")
                        .font(k.ty.small)
                        .color(c.text_faint),
                )
                .child(
                    Link::new("Add a Spotify client ID in Settings")
                        .variant(LinkVariant::Muted)
                        .underline(LinkUnderline::Always)
                        .control_size(ControlSize::Small)
                        .font(k.ty.small)
                        .on_press(|state: &mut AppState| state.section = Section::Settings)
                        .build(k)
                        .key("first-run-settings"),
                ),
        );
    }

    col()
        .key("library")
        .w_full()
        .h_full()
        .px(PAGE_PAD_X)
        .py(PAGE_PAD_Y)
        .justify_center()
        .child(
            row()
                .key("library-empty")
                .w_full()
                .gap(56.0)
                .center_y()
                .child(intro)
                .child(record_sleeve(k)),
        )
}

/// A flat record-in-sleeve illustration for the empty state: one accent label
/// on near-black vinyl inside a quiet, bordered sleeve. Purely decorative.
fn record_sleeve(k: &Kit) -> El {
    let c = &k.c;
    let vinyl = el()
        .key("vinyl")
        .size(132.0, 132.0)
        .radius(66.0)
        .fill(c.bg_deep)
        .border(1.0, c.border_strong)
        .center()
        .child(
            el().key("groove")
                .size(100.0, 100.0)
                .radius(50.0)
                .border(1.0, c.border_muted)
                .center()
                .child(
                    el().key("label")
                        .size(46.0, 46.0)
                        .radius(23.0)
                        .fill(c.bg_accent)
                        .center()
                        .child(
                            el().key("spindle")
                                .size(6.0, 6.0)
                                .radius(3.0)
                                .fill(c.bg_deep),
                        ),
                ),
        );

    col()
        .key("sleeve")
        .size(184.0, 184.0)
        .center()
        .radius(10.0)
        .fill(c.layer_02)
        .border(1.0, c.border_base)
        .child(vinyl)
        .a11y_hidden()
}

// -------------------------------------------------------------------------
// Collections shelf
// -------------------------------------------------------------------------

fn collections_view(state: &AppState, k: &Kit) -> El {
    let header = page_header(
        "Spotify Library",
        "Your collections",
        "Liked Songs first, then your playlists — pick one to browse its tracks.",
        k,
    );
    let body = if state.library.collections_loading && state.library.collections.is_empty() {
        loading_state("Loading your Spotify collections…", k)
    } else if let Some(error) = &state.library.collections_error
        && state.library.collections.is_empty()
    {
        library_error_state(error, k)
    } else if state.library.collections.is_empty() {
        empty_collections_state(k)
    } else {
        collections_list(state, k)
    };
    col()
        .key("library")
        .w_full()
        .h_full()
        .px(PAGE_PAD_X)
        .py(PAGE_PAD_Y)
        .child(header)
        .child(body.mt(22.0))
}

fn loading_state(message: &str, k: &Kit) -> El {
    col()
        .key("library-loading")
        .w_full()
        .grow(1.0)
        .center()
        .gap(10.0)
        .child(Loader::new().size(18.0).essential(true).build(k))
        .child(
            text(message.to_owned())
                .key("loading-text")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        )
}

fn library_error_state(error: &OpError, k: &Kit) -> El {
    let c = &k.c;
    col()
        .key("library-error")
        .w_full()
        .max_w(640.0)
        .gap(10.0)
        .padding(18.0)
        .radius(k.radius.md)
        .fill(c.layer_02)
        .border(1.0, c.danger.border)
        .child(
            row()
                .key("error-heading")
                .gap(10.0)
                .center_y()
                .child(
                    icon(&glyphs::WARNING, 16.0)
                        .color(c.danger.fg)
                        .a11y_hidden(),
                )
                .child(
                    text("Your Spotify library didn't load.")
                        .key("error-title")
                        .font(k.ty.ui_medium)
                        .color(c.text_base),
                ),
        )
        .child(
            text(error.message())
                .key("library-error-message")
                .font(k.ty.ui)
                .color(c.text_muted)
                .wrap(),
        )
        .child(
            row()
                .key("error-actions")
                .gap(8.0)
                .mt(4.0)
                .child(
                    primary_button("Retry", k)
                        .control_size(ControlSize::Small)
                        .on_press(|state: &mut AppState, _tx: &mut rune::Tx| {
                            state.load_collections_page(0)
                        })
                        .build(k)
                        .key("retry-collections"),
                )
                .child(
                    secondary_button("Reconnect Spotify", k)
                        .on_press(|state: &mut AppState, _tx: &mut rune::Tx| {
                            state.connect_spotify()
                        })
                        .build(k)
                        .key("reconnect-spotify"),
                ),
        )
}

fn empty_collections_state(k: &Kit) -> El {
    let c = &k.c;
    col()
        .key("collections-empty")
        .w_full()
        .grow(1.0)
        .gap(8.0)
        .padding(18.0)
        .radius(k.radius.md)
        .fill(c.layer_02)
        .border(1.0, c.border_muted)
        .child(
            text("No playlists yet.")
                .key("empty-title")
                .font(k.ty.ui_medium)
                .color(c.text_base),
        )
        .child(
            text("Like a few songs or follow playlists in Spotify and they'll show up here.")
                .key("empty-body")
                .font(k.ty.ui)
                .color(c.text_muted)
                .wrap(),
        )
}

fn collections_list(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let collections = &state.library.collections;
    let mut list = col().key("collections-list").w_full().gap(2.0);
    for (row_index, pair) in collections.chunks(2).enumerate() {
        let mut line = row()
            .key(format!("collection-row-{row_index}"))
            .w_full()
            .gap(16.0)
            .items_start()
            .child(
                col()
                    .key("collection-cell-a")
                    .grow(1.0)
                    .min_w(0.0)
                    .child(collection_tile(&pair[0], state, k)),
            );
        if pair.len() == 2 {
            line = line.child(
                col()
                    .key("collection-cell-b")
                    .grow(1.0)
                    .min_w(0.0)
                    .child(collection_tile(&pair[1], state, k)),
            );
        } else {
            line = line.child(col().key("collection-cell-empty").grow(1.0));
        }
        list = list.child(line);
    }

    let total = state.library.collections_total;
    let shown = collections.len() as u64;
    let offset = state.library.collections_offset;
    let limit = u64::from(state.library.collections_limit.max(1));
    let loading = state.library.collections_loading;
    let prev_offset = offset.saturating_sub(limit);
    let next_offset = offset + limit;
    let prev_disabled = loading || offset == 0;
    let next_disabled = loading || next_offset >= total;
    let footer = row()
        .key("collections-footer")
        .w_full()
        .justify_between()
        .center_y()
        .mt(16.0)
        .child(
            text(format!("{} shown · {} in library", shown.min(total), total))
                .key("collections-count")
                .font(k.ty.small)
                .color(c.text_muted),
        )
        .child(
            row()
                .key("collections-pages")
                .gap(6.0)
                .center_y()
                .child(
                    pagination_button("Previous", !prev_disabled)
                        .on_press(move |state: &mut AppState, _tx: &mut rune::Tx| {
                            state.load_collections_page(prev_offset)
                        })
                        .build(k)
                        .key("collections-prev"),
                )
                .child(
                    pagination_button("Next", !next_disabled)
                        .on_press(move |state: &mut AppState, _tx: &mut rune::Tx| {
                            state.load_collections_page(next_offset)
                        })
                        .build(k)
                        .key("collections-next"),
                ),
        );

    col()
        .key("collections-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(list)
        .child(footer)
}

fn pagination_button(label: &str, enabled: bool) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .disabled(!enabled)
}

fn collection_tile(collection: &Collection, state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let collection_id = collection.id.clone();
    let art = cover(
        state,
        collection.art.as_deref(),
        &collection.name,
        48.0,
        k.radius.sm,
        k,
    );
    let meta = match collection.kind {
        CollectionKind::LikedSongs => format!("Liked Songs · {} tracks", collection.track_count),
        CollectionKind::Playlist => match &collection.owner {
            Some(owner) => format!("Playlist · {owner} · {} tracks", collection.track_count),
            None => format!("Playlist · {} tracks", collection.track_count),
        },
    };
    let mut name_row = row().key("collection-name-row").gap(6.0).center_y().child(
        text(collection.name.clone())
            .key("collection-name")
            .font(k.ty.ui_medium)
            .color(c.text_base)
            .truncate(),
    );
    if collection.kind == CollectionKind::LikedSongs {
        name_row = name_row.child(icon(&icons::HEART, 12.0).color(c.bg_accent).a11y_hidden());
    }
    row()
        .key(format!("collection-{}", collection.id))
        .role("button")
        .label(format!("Open {}", collection.name))
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .w_full()
        .h(64.0)
        .px(10.0)
        .gap(12.0)
        .center_y()
        .radius(k.radius.md)
        .fill(Color::TRANSPARENT)
        .hover_fill(c.layer_02)
        .press_fill(c.layer_03)
        .on_press(move |state: &mut AppState, _tx: &mut rune::Tx| {
            state.open_collection(&collection_id)
        })
        .child(art)
        .child(
            col()
                .key("collection-copy")
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(name_row)
                .child(
                    text(meta)
                        .key("collection-meta")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                ),
        )
        .child(
            icon(&glyphs::CHEVRON_RIGHT, 14.0)
                .color(c.icon_muted)
                .a11y_hidden(),
        )
}

// -------------------------------------------------------------------------
// Collection tracks + match panel
// -------------------------------------------------------------------------

fn tracks_view(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let collection = state
        .library
        .selected_collection
        .as_deref()
        .and_then(|id| {
            state
                .library
                .collections
                .iter()
                .find(|collection| collection.id == id)
        })
        .cloned();
    let (name, eyebrow_label, meta, art_url) = match &collection {
        Some(collection) => {
            let (label, meta) = match collection.kind {
                CollectionKind::LikedSongs => (
                    "Liked Songs",
                    format!(
                        "{} tracks · page {} of {}",
                        state.library.tracks_total,
                        page_number(state),
                        page_count(state)
                    ),
                ),
                CollectionKind::Playlist => (
                    "Playlist",
                    match &collection.owner {
                        Some(owner) => format!(
                            "{owner} · {} tracks · page {} of {}",
                            state.library.tracks_total,
                            page_number(state),
                            page_count(state)
                        ),
                        None => format!(
                            "{} tracks · page {} of {}",
                            state.library.tracks_total,
                            page_number(state),
                            page_count(state)
                        ),
                    },
                ),
            };
            (collection.name.clone(), label, meta, collection.art.clone())
        }
        None => (
            "Collection".to_owned(),
            "Collection",
            format!("{} tracks", state.library.tracks_total),
            None,
        ),
    };

    let header = row()
        .key("collection-header")
        .w_full()
        .gap(16.0)
        .center_y()
        .child(cover(
            state,
            art_url.as_deref(),
            &name,
            84.0,
            k.radius.md,
            k,
        ))
        .child(
            col()
                .key("collection-copy")
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(eyebrow(eyebrow_label, k))
                .child(
                    text(name)
                        .key("collection-title")
                        .font(theme::title())
                        .color(c.text_base)
                        .truncate(),
                )
                .child(
                    text(meta)
                        .key("collection-meta")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                ),
        );

    let left = col()
        .key("tracks-column")
        .w(496.0)
        .shrink_by(1.0)
        .min_w(300.0)
        .h_full()
        .min_h(0.0)
        .gap(8.0)
        .child(selection_toolbar(state, k))
        .child(tracks_list(state, k))
        .child(tracks_pagination(state, k));

    col()
        .key("library")
        .w_full()
        .h_full()
        .px(PAGE_PAD_X)
        .py(PAGE_PAD_Y)
        .child(
            row().key("tracks-back-row").w_full().child(
                Button::new("Library")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .leading(icon(&glyphs::CHEVRON_LEFT, 14.0))
                    .on_press(|state: &mut AppState, _tx: &mut rune::Tx| state.leave_collection())
                    .build(k)
                    .key("back-to-library"),
            ),
        )
        .child(header.mt(6.0))
        .child(
            row()
                .key("tracks-body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .gap(24.0)
                .mt(14.0)
                .child(left)
                .child(match_panel(state, k)),
        )
}

fn page_number(state: &AppState) -> u64 {
    let limit = u64::from(state.library.tracks_limit.max(1));
    state.library.tracks_offset / limit + 1
}

fn page_count(state: &AppState) -> u64 {
    let limit = u64::from(state.library.tracks_limit.max(1));
    if state.library.tracks_total == 0 {
        1
    } else {
        state.library.tracks_total.div_ceil(limit).max(1)
    }
}

fn selection_toolbar(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let selected = state
        .library
        .tracks
        .iter()
        .filter(|track| state.selected_tracks.contains(&track.id))
        .count();
    let all = state.page_all_selected();
    let some = state.page_any_selected();
    let queueable = state.queueable_selected_items().len();
    row()
        .key("selection-toolbar")
        .w_full()
        .min_h(28.0)
        .gap(10.0)
        .center_y()
        .child(
            Checkbox::new(all)
                .indeterminate(some && !all)
                .label("Select all tracks on this page")
                .hide_label()
                .on_toggle(|state: &mut AppState| state.toggle_select_page())
                .build(k)
                .key("select-page"),
        )
        .child(
            text(if selected == 0 {
                "No tracks selected".to_owned()
            } else {
                format!("{selected} selected")
            })
            .key("selected-count")
            .font(k.ty.small)
            .color(if selected == 0 {
                c.text_muted
            } else {
                c.text_base
            }),
        )
        .child(el().key("selection-spacer").grow(1.0))
        .child(
            secondary_button("Auto-match selected", k)
                .disabled(selected == 0)
                .on_press(|state: &mut AppState, _tx: &mut rune::Tx| state.auto_match_selected())
                .build(k)
                .key("auto-match-selected"),
        )
        .child(
            primary_button("Queue selected", k)
                .control_size(ControlSize::Small)
                .disabled(queueable == 0)
                .on_press(|state: &mut AppState, _tx: &mut rune::Tx| state.queue_selected())
                .build(k)
                .key("queue-selected"),
        )
}

fn tracks_list(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    if let Some(error) = &state.library.tracks_error {
        let offset = state.library.tracks_offset;
        return col()
            .key("tracks-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(
                col()
                    .key("tracks-error")
                    .w_full()
                    .gap(10.0)
                    .padding(16.0)
                    .radius(k.radius.md)
                    .fill(c.layer_02)
                    .border(1.0, c.danger.border)
                    .child(
                        row()
                            .key("error-heading")
                            .gap(8.0)
                            .center_y()
                            .child(
                                icon(&glyphs::WARNING, 16.0)
                                    .color(c.danger.fg)
                                    .a11y_hidden(),
                            )
                            .child(
                                text("Tracks didn't load.")
                                    .key("error-title")
                                    .font(k.ty.ui_medium)
                                    .color(c.text_base),
                            ),
                    )
                    .child(
                        text(error.message())
                            .key("tracks-error-message")
                            .font(k.ty.ui)
                            .color(c.text_muted)
                            .wrap(),
                    )
                    .child(
                        primary_button("Retry", k)
                            .control_size(ControlSize::Small)
                            .on_press(move |state: &mut AppState, _tx: &mut rune::Tx| {
                                state.load_tracks_page(offset)
                            })
                            .build(k)
                            .key("retry-tracks"),
                    ),
            );
    }
    if state.library.tracks_loading && state.library.tracks.is_empty() {
        return col()
            .key("tracks-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .gap(10.0)
            .child(Loader::new().size(18.0).essential(true).build(k))
            .child(
                text("Loading tracks…")
                    .key("tracks-loading")
                    .font(k.ty.ui)
                    .color(c.text_muted),
            );
    }
    if state.library.tracks.is_empty() {
        return col()
            .key("tracks-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(16.0)
            .child(
                text("No tracks on this page.")
                    .key("tracks-empty")
                    .font(k.ty.ui)
                    .color(c.text_muted),
            );
    }

    let kit = k.clone();
    let rows = col()
        .key("tracks-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            state.library.tracks.len(),
            54.0,
            |state: &AppState, index| Cow::Borrowed(state.library.tracks[index].id.as_str()),
            move |state: &AppState, index| track_row(state, index, &kit),
        );
    col()
        .key("tracks-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(rows)
}

fn tracks_pagination(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let total = state.library.tracks_total;
    let shown = state.library.tracks.len() as u64;
    let offset = state.library.tracks_offset;
    let limit = u64::from(state.library.tracks_limit.max(1));
    let loading = state.library.tracks_loading;
    let range_text = if total == 0 || shown == 0 {
        format!("0 of {total}")
    } else {
        format!("{}–{} of {total}", offset + 1, offset + shown)
    };
    let prev_offset = offset.saturating_sub(limit);
    let next_offset = offset + limit;
    let prev_disabled = loading || offset == 0;
    let next_disabled = loading || next_offset >= total;
    row()
        .key("tracks-pagination")
        .w_full()
        .min_h(28.0)
        .justify_between()
        .center_y()
        .child(
            text(range_text)
                .key("tracks-range")
                .font(k.ty.small)
                .color(c.text_muted),
        )
        .child(
            row()
                .key("tracks-pages")
                .gap(6.0)
                .center_y()
                .child(
                    Button::new("Previous")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(prev_disabled)
                        .on_press(move |state: &mut AppState, _tx: &mut rune::Tx| {
                            state.load_tracks_page(prev_offset)
                        })
                        .build(k)
                        .key("tracks-prev"),
                )
                .child(
                    text(format!(
                        "Page {} of {}",
                        page_number(state),
                        page_count(state)
                    ))
                    .key("tracks-page-count")
                    .font(theme::mono_small())
                    .color(c.text_muted),
                )
                .child(
                    Button::new("Next")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(next_disabled)
                        .on_press(move |state: &mut AppState, _tx: &mut rune::Tx| {
                            state.load_tracks_page(next_offset)
                        })
                        .build(k)
                        .key("tracks-next"),
                ),
        )
}

fn track_row(state: &AppState, index: usize, k: &Kit) -> El {
    let c = &k.c;
    let Some(track) = state.library.tracks.get(index) else {
        return el();
    };
    let active = state.active_track.as_deref() == Some(track.id.as_str());
    let selected = state.selected_tracks.contains(&track.id);
    let track_id = track.id.clone();

    let mut entry = row()
        .key(format!("track-{}", track.id))
        .w_full()
        .h(54.0)
        .gap(10.0)
        .center_y()
        .px(4.0)
        .radius(k.radius.sm)
        .fill(if active {
            c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(c.layer_02)
        .child(
            el().key("active-rule")
                .w(2.0)
                .h(22.0)
                .radius(1.0)
                .fill(if active {
                    c.bg_accent
                } else {
                    Color::TRANSPARENT
                }),
        )
        .child(
            Checkbox::new(selected)
                .label(format!("Select {}", track.name))
                .hide_label()
                .on_toggle(move |state: &mut AppState| state.toggle_track_selected(&track_id))
                .build(k)
                .key(format!("track-select-{}", track.id)),
        );

    let open_id = track.id.clone();
    let mut meta = track.artists.join(", ");
    if let Some(album) = &track.album_name
        && !album.is_empty()
    {
        meta.push_str(" · ");
        meta.push_str(album);
    }
    let kit = k.clone();
    let open_region = row()
        .key(format!("track-open-{}", track.id))
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .center_y()
        .role("button")
        .label(format!("Open match panel for {}", track.name))
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .on_press(move |state: &mut AppState, _tx: &mut rune::Tx| {
            state.select_active_track(&open_id)
        })
        .child(cover(
            state,
            track.album_art.as_deref(),
            &track.name,
            36.0,
            k.radius.xs,
            &kit,
        ))
        .child(
            col()
                .key("track-copy")
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(track.name.clone())
                        .key("track-title")
                        .font(k.ty.ui_medium)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(
                    text(meta)
                        .key("track-meta")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                ),
        );
    entry = entry.child(open_region);

    if track.explicit {
        entry = entry.child(
            Badge::new("E")
                .variant(BadgeVariant::Neutral)
                .mono()
                .a11y_label("Explicit track")
                .build(k)
                .key("track-explicit"),
        );
    }
    entry = entry
        .child(
            text(format_duration_ms(track.duration_ms))
                .key("track-duration")
                .font(theme::mono_small())
                .color(c.text_muted)
                .w(34.0),
        )
        .child(match_button(state, track, k));
    entry
}

fn match_button(state: &AppState, track: &Track, k: &Kit) -> El {
    let (label, loading) = match state.matches.get(&track.id) {
        Some(MatchState::Loading) => ("Matching…", true),
        Some(MatchState::Loaded(_)) => ("Matches", false),
        Some(MatchState::Error(_)) => ("Retry", false),
        _ => ("Match", false),
    };
    let track_id = track.id.clone();
    let track_for_match = track.clone();
    let mut button = Button::new(label)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .disabled(loading);
    if !loading {
        button = button.on_press(move |state: &mut AppState, _tx: &mut rune::Tx| {
            state.select_active_track(&track_id);
            match state.matches.get(&track_id) {
                Some(MatchState::Loaded(_)) => {}
                _ => state.match_track(&track_for_match),
            }
        });
    }
    button.build(k).key(format!("track-match-{}", track.id))
}

// -------------------------------------------------------------------------
// Match panel
// -------------------------------------------------------------------------

fn match_panel(state: &AppState, k: &Kit) -> El {
    let Some(track) = state
        .active_track
        .as_deref()
        .and_then(|id| state.find_track(id))
        .cloned()
    else {
        return match_placeholder(k);
    };
    let c = &k.c;
    let floor = state.config.confidence_floor;
    let panel = col()
        .key("match-panel")
        .grow(1.0)
        .min_w(280.0)
        .h_full()
        .min_h(0.0)
        .padding(18.0)
        .gap(10.0)
        .radius(k.radius.lg)
        .fill(c.layer_02)
        .border(1.0, c.border_muted)
        .child(
            row()
                .key("match-eyebrow")
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    el().key("rule")
                        .w(18.0)
                        .h(2.0)
                        .radius(1.0)
                        .fill(c.bg_accent),
                )
                .child(
                    text("TRACK MATCH")
                        .key("match-eyebrow-label")
                        .font(theme::eyebrow())
                        .color(c.text_muted),
                )
                .child(el().key("eyebrow-spacer").grow(1.0))
                .child(
                    row()
                        .key("floor-legend")
                        .gap(6.0)
                        .center_y()
                        .child(
                            el().key("floor-legend-tick")
                                .w(1.0)
                                .h(10.0)
                                .fill(c.text_faint),
                        )
                        .child(
                            text(format!("FLOOR {floor}"))
                                .key("floor-label")
                                .font(theme::mono_small())
                                .color(c.text_muted),
                        ),
                ),
        )
        .child(track_summary(&track, state, k))
        .child(Divider::horizontal().build(k).key("match-divider"));

    let body = match state.matches.get(&track.id) {
        Some(MatchState::Loading) => match_loading(k),
        Some(MatchState::Loaded(result)) => match_loaded(state, &track, result, k),
        Some(MatchState::Error(error)) => match_error(error, &track, k),
        _ => match_idle(&track, k),
    };
    panel.child(body)
}

fn match_placeholder(k: &Kit) -> El {
    let c = &k.c;
    col()
        .key("match-panel")
        .grow(1.0)
        .min_w(280.0)
        .h_full()
        .padding(18.0)
        .gap(10.0)
        .radius(k.radius.lg)
        .fill(c.layer_02)
        .border(1.0, c.border_muted)
        .child(
            row()
                .key("match-eyebrow")
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    el().key("rule")
                        .w(18.0)
                        .h(2.0)
                        .radius(1.0)
                        .fill(c.bg_accent),
                )
                .child(
                    text("TRACK MATCH")
                        .key("match-eyebrow-label")
                        .font(theme::eyebrow())
                        .color(c.text_muted),
                ),
        )
        .child(
            col()
                .key("match-empty")
                .w_full()
                .grow(1.0)
                .gap(10.0)
                .items_center()
                .justify_center()
                .child(icon(&icons::RECORD, 26.0).color(c.icon_muted).a11y_hidden())
                .child(
                    text("Pick a track to match")
                        .key("match-empty-title")
                        .font(k.ty.ui_medium)
                        .color(c.text_base),
                )
                .child(
                    text("Ranked YouTube candidates and duration confidence appear here.")
                        .key("match-empty-body")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap()
                        .max_w(220.0),
                ),
        )
}

fn track_summary(track: &Track, state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let mut meta = track.artists.join(", ");
    if let Some(album) = &track.album_name
        && !album.is_empty()
    {
        meta.push_str(" · ");
        meta.push_str(album);
    }
    meta.push_str(" · ");
    meta.push_str(&format_duration_ms(track.duration_ms));
    if track.explicit {
        meta.push_str(" · Explicit");
    }
    row()
        .key("match-track")
        .w_full()
        .gap(12.0)
        .center_y()
        .child(cover(
            state,
            track.album_art.as_deref(),
            &track.name,
            56.0,
            k.radius.sm,
            k,
        ))
        .child(
            col()
                .key("match-track-copy")
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(track.name.clone())
                        .key("match-track-title")
                        .font(theme::heading())
                        .color(c.text_base)
                        .truncate(),
                )
                .child(
                    text(meta)
                        .key("match-track-meta")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                ),
        )
}

fn match_idle(track: &Track, k: &Kit) -> El {
    let c = &k.c;
    let track_for_match = track.clone();
    col()
        .key("match-idle")
        .w_full()
        .gap(10.0)
        .mt(2.0)
        .child(
            text("Find the right upload.")
                .key("match-idle-title")
                .font(k.ty.body_medium)
                .color(c.text_base),
        )
        .child(
            text("Search YouTube for candidates and compare their duration confidence against this track's length.")
                .key("match-idle-body")
                .font(k.ty.ui)
                .color(c.text_muted)
                .wrap(),
        )
        .child(
            row()
                .key("match-idle-actions")
                .mt(4.0)
                .child(
                    primary_button("Find matches", k)
                        .control_size(ControlSize::Small)
                        .leading(icon(&glyphs::SEARCH, 14.0))
                        .on_press(move |state: &mut AppState, _tx: &mut rune::Tx| {
                            state.match_track(&track_for_match)
                        })
                        .build(k)
                        .key("find-matches"),
                ),
        )
}

fn match_loading(k: &Kit) -> El {
    let c = &k.c;
    col().key("match-loading").w_full().gap(10.0).mt(2.0).child(
        row()
            .key("match-loading-row")
            .gap(10.0)
            .center_y()
            .child(Loader::new().size(16.0).essential(true).build(k))
            .child(
                text("Searching YouTube for candidates…")
                    .key("match-loading-text")
                    .font(k.ty.ui)
                    .color(c.text_muted),
            ),
    )
}

fn match_error(error: &OpError, track: &Track, k: &Kit) -> El {
    let c = &k.c;
    let track_for_match = track.clone();
    col()
        .key("match-error")
        .w_full()
        .gap(10.0)
        .mt(2.0)
        .child(
            row()
                .key("match-error-heading")
                .gap(8.0)
                .center_y()
                .child(
                    icon(&glyphs::WARNING, 16.0)
                        .color(c.warning.fg)
                        .a11y_hidden(),
                )
                .child(
                    text("Match unavailable")
                        .key("match-error-title")
                        .font(k.ty.ui_medium)
                        .color(c.text_base),
                ),
        )
        .child(
            text(error.message())
                .key("match-error-message")
                .font(k.ty.ui)
                .color(c.text_muted)
                .wrap(),
        )
        .child(
            row().key("match-error-actions").mt(4.0).child(
                primary_button("Retry match", k)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut AppState, _tx: &mut rune::Tx| {
                        state.match_track(&track_for_match)
                    })
                    .build(k)
                    .key("retry-match"),
            ),
        )
}

fn match_loaded(state: &AppState, track: &Track, result: &AutoMatchResult, k: &Kit) -> El {
    let c = &k.c;
    let floor = state.config.confidence_floor;
    let picked = state.picked_candidates.get(&track.id).map(String::as_str);

    let (decision_label, decision_note) = match result.decision {
        AutoMatchDecision::AutoAccept => (
            "Auto-accepted",
            format!("Top pick clears your floor of {floor}."),
        ),
        AutoMatchDecision::NeedsReview => (
            "Needs review",
            format!("No candidate reached your floor of {floor}. Pick one."),
        ),
    };
    let decision_badge = match result.decision {
        AutoMatchDecision::AutoAccept => Badge::new(decision_label)
            .variant(BadgeVariant::Neutral)
            .colors(
                c.bg_accent.alpha(0.14),
                c.text_accent,
                Some(c.bg_accent.alpha(0.38)),
            )
            .build(k)
            .key("match-decision"),
        AutoMatchDecision::NeedsReview => Badge::new(decision_label)
            .variant(BadgeVariant::Warning)
            .build(k)
            .key("match-decision"),
    };

    let mut list = col().key("candidate-list").w_full().gap(6.0);
    for candidate in &result.candidates {
        list = list.child(candidate_row(candidate, picked, floor, &track.id, k));
    }

    let picked_candidate = picked.and_then(|video_id| {
        result
            .candidates
            .iter()
            .find(|candidate| candidate.video_id == video_id)
    });

    let footer_note = if picked_candidate.is_some() {
        format!("{} candidates · pick one to queue", result.candidates.len())
    } else {
        format!("{} candidates · choose one below", result.candidates.len())
    };
    let mut queue_button = primary_button("Queue download", k)
        .control_size(ControlSize::Small)
        .disabled(picked_candidate.is_none());
    if let Some(candidate) = picked_candidate {
        let track = track.clone();
        let candidate = candidate.clone();
        queue_button = queue_button.on_press(move |state: &mut AppState, _tx: &mut rune::Tx| {
            state.queue_download(&track, &candidate)
        });
    }

    col()
        .key("match-loaded")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(10.0)
        .child(
            row()
                .key("match-decision-row")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(decision_badge)
                .child(
                    text(decision_note)
                        .key("match-decision-note")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                ),
        )
        .child(
            col()
                .key("candidates-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list),
        )
        .child(
            row()
                .key("match-footer")
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    text(footer_note)
                        .key("match-footer-note")
                        .font(k.ty.small)
                        .color(c.text_muted),
                )
                .child(el().key("match-footer-spacer").grow(1.0))
                .child(queue_button.build(k).key("queue-download")),
        )
}

fn candidate_row(
    candidate: &MatchCandidate,
    picked: Option<&str>,
    floor: u8,
    track_id: &str,
    k: &Kit,
) -> El {
    let c = &k.c;
    let is_picked = picked == Some(candidate.video_id.as_str());
    let confidence_text = match candidate.confidence {
        Some(value) => format!("confidence {value} of 100"),
        None => "confidence not scored".to_owned(),
    };
    let channel = candidate
        .channel
        .clone()
        .unwrap_or_else(|| "Unknown channel".to_owned());
    let label = format!("{} — {} — {}", candidate.title, channel, confidence_text);

    let mut indicator = el()
        .key("candidate-pick")
        .size(16.0, 16.0)
        .radius(8.0)
        .border(
            1.0,
            if is_picked {
                c.bg_accent
            } else {
                c.border_strong
            },
        )
        .center();
    if is_picked {
        indicator = indicator.child(el().size(8.0, 8.0).radius(4.0).fill(c.bg_accent));
    }

    let meta = match (candidate.channel.as_deref(), candidate.duration_secs) {
        (Some(channel), Some(secs)) => format!("{channel} · {}:{:02}", secs / 60, secs % 60),
        (None, Some(secs)) => format!("{}:{:02}", secs / 60, secs % 60),
        (Some(channel), None) => channel.to_owned(),
        (None, None) => "Duration unknown".to_owned(),
    };
    let mut meta_row = row().key("candidate-meta-row").gap(6.0).center_y().child(
        text(meta)
            .key("candidate-meta")
            .font(k.ty.small)
            .color(c.text_muted)
            .truncate(),
    );
    if candidate.explicit {
        meta_row = meta_row.child(
            Badge::new("Explicit")
                .variant(BadgeVariant::Neutral)
                .mono()
                .build(k)
                .key("candidate-explicit"),
        );
    }
    if candidate.clean {
        meta_row = meta_row.child(
            Badge::new("Clean")
                .variant(BadgeVariant::Success)
                .mono()
                .build(k)
                .key("candidate-clean"),
        );
    }

    let video_id = candidate.video_id.clone();
    let track_id = track_id.to_owned();
    row()
        .key(format!("candidate-{}", candidate.video_id))
        .role("radio")
        .label(label)
        .checked(is_picked)
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .w_full()
        .gap(10.0)
        .center_y()
        .px(10.0)
        .py(8.0)
        .radius(k.radius.md)
        .fill(if is_picked {
            c.bg_accent.alpha(0.10)
        } else {
            c.layer_01
        })
        .border(
            1.0,
            if is_picked {
                c.bg_accent.alpha(0.55)
            } else {
                c.border_muted
            },
        )
        .hover_fill(if is_picked {
            c.bg_accent.alpha(0.14)
        } else {
            c.layer_03
        })
        .on_press(move |state: &mut AppState, _tx: &mut rune::Tx| {
            state
                .picked_candidates
                .insert(track_id.clone(), video_id.clone());
        })
        .child(indicator)
        .child(
            col()
                .key("candidate-copy")
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(candidate.title.clone())
                        .key("candidate-title")
                        .font(k.ty.ui_medium)
                        .color(c.text_base)
                        .wrap(),
                )
                .child(meta_row),
        )
        .child(confidence_gauge(candidate.confidence, floor, k))
}

/// The confidence indicator: numeric score + thin fill bar with a floor tick.
/// Candidates below the floor turn the warning colour. Pure rendering of
/// core-produced values; no confidence math happens here.
fn confidence_gauge(confidence: Option<u8>, floor: u8, k: &Kit) -> El {
    let c = &k.c;
    let below_floor = confidence.is_some_and(|value| value < floor);
    let ink = match confidence {
        Some(_) if below_floor => c.warning.fg,
        Some(_) => c.text_base,
        None => c.text_muted,
    };
    let bar_color = match confidence {
        Some(_) if below_floor => c.warning.fg,
        Some(_) => c.bg_accent,
        None => c.border_strong,
    };
    let fill_width = confidence
        .map(|value| 64.0 * f32::from(value.min(100)) / 100.0)
        .unwrap_or(0.0);
    let tick_x = (64.0 * f32::from(floor.min(100)) / 100.0 - 0.5).clamp(0.0, 63.5);
    let text_value = confidence
        .map(|value| value.to_string())
        .unwrap_or_else(|| "n/a".to_owned());
    row()
        .key("confidence-gauge")
        .gap(6.0)
        .center_y()
        .child(
            col()
                .key("confidence-value-column")
                .w(24.0)
                .items_end()
                .child(
                    text(text_value)
                        .key("confidence-value")
                        .font(theme::mono_small())
                        .color(ink),
                ),
        )
        .child(
            el().key("confidence-track-box")
                .size(64.0, 12.0)
                .a11y_hidden()
                .child(
                    el().key("confidence-track")
                        .absolute(0.0, 4.0)
                        .w(64.0)
                        .h(4.0)
                        .radius(2.0)
                        .fill(c.border_muted),
                )
                .child(
                    el().key("confidence-fill")
                        .absolute(0.0, 4.0)
                        .w(fill_width)
                        .h(4.0)
                        .radius(2.0)
                        .fill(bar_color),
                )
                .child(
                    el().key("confidence-floor-tick")
                        .absolute(tick_x, 1.0)
                        .w(1.0)
                        .h(10.0)
                        .fill(c.text_faint),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenes;
    use rune::{Env, Runtime};
    use std::collections::HashSet;

    fn render(name: &str) -> Runtime<AppState> {
        let (_, apply) = scenes::SCENES
            .iter()
            .find(|(scene_name, _)| *scene_name == name)
            .expect("scene registered");
        let mut state = AppState::new();
        apply(&mut state);
        let runtime = Runtime::new(
            state,
            super::super::view,
            (1280.0, 800.0),
            Env::new(true, 1.0),
        );
        let mut runtime = runtime;
        runtime.frame(0.0);
        runtime.frame(1.0 / 60.0);
        runtime
    }

    fn node<'a>(tree: &'a rune::rune_json::Value, key: &str) -> Option<&'a rune::rune_json::Value> {
        fn find<'a>(
            node: &'a rune::rune_json::Value,
            key: &str,
        ) -> Option<&'a rune::rune_json::Value> {
            if node.get("key").and_then(|value| value.as_str()) == Some(key) {
                return Some(node);
            }
            node.get("children")?
                .as_array()?
                .iter()
                .find_map(|child| find(child, key))
        }
        find(tree, key)
    }

    fn keys_with_prefix(tree: &rune::rune_json::Value, prefix: &str) -> Vec<String> {
        fn walk(node: &rune::rune_json::Value, prefix: &str, out: &mut Vec<String>) {
            if let Some(key) = node.get("key").and_then(|value| value.as_str())
                && key.starts_with(prefix)
            {
                out.push(key.to_owned());
            }
            if let Some(children) = node.get("children").and_then(|value| value.as_array()) {
                for child in children {
                    walk(child, prefix, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(tree, prefix, &mut out);
        out.dedup();
        out
    }

    #[test]
    fn jobs_screen_only_exposes_approve_reject_for_pending_rows() {
        let runtime = render("jobs-all");
        let tree = runtime.accessibility_json();
        let approve = keys_with_prefix(&tree, "approve-approval-");
        let reject = keys_with_prefix(&tree, "reject-approval-");
        assert_eq!(
            approve.len(),
            2,
            "only the pending jobs get Approve: {approve:?}"
        );
        assert_eq!(
            reject.len(),
            2,
            "only the pending jobs get Reject: {reject:?}"
        );
        let state = &runtime.state;
        assert_eq!(state.pending_approvals(), 2);
        assert_eq!(state.jobs.len(), 7);
        assert!(node(&tree, "jobs-heading").is_some());
        assert!(node(&tree, "job-queued").is_some() || node(&tree, "queue-list").is_some());
    }

    #[test]
    fn approval_agent_render_shows_initiator_note_and_reason_and_persistent_badge() {
        let runtime = render("approval-agent");
        let tree = runtime.accessibility_json();
        let approve = keys_with_prefix(&tree, "approve-approval-");
        let reject = keys_with_prefix(&tree, "reject-approval-");
        assert_eq!(
            approve.len(),
            6,
            "six pending approvals get six Approve buttons"
        );
        assert_eq!(reject.len(), 6);
        assert!(node(&tree, "approvals-badge").is_some());
        let json = tree.to_string();
        assert!(json.contains("Agent"), "initiator rendered");
        assert!(
            json.contains("studio album"),
            "note rendered (possibly split)"
        );
        assert!(json.contains("Batch over limit"), "gate reason rendered");
    }

    #[test]
    fn error_scenes_render_operation_context_not_bare_strings() {
        let runtime = render("match-error");
        let tree = runtime.accessibility_json();
        let json = tree.to_string();
        assert!(
            json.contains("Could not match"),
            "match error keeps operation context"
        );
        assert!(json.contains("YouTube search failed"));

        let runtime = render("library-error");
        let tree = runtime.accessibility_json();
        let json = tree.to_string();
        assert!(json.contains("Could not load collections"));
        assert!(node(&tree, "retry-collections").is_some());

        let runtime = render("settings-error");
        let tree = runtime.accessibility_json();
        let json = tree.to_string();
        assert!(json.contains("Could not save settings"));
        assert!(json.contains("confidence_floor"));
    }

    #[test]
    fn match_panel_renders_ranked_candidates_and_confidence_indicator() {
        let runtime = render("match-panel");
        let tree = runtime.accessibility_json();
        let candidates = keys_with_prefix(&tree, "candidate-MvLowTide");
        let unique: HashSet<&String> = candidates.iter().collect();
        assert_eq!(
            unique.len(),
            5,
            "five ranked candidates rendered: {candidates:?}"
        );
        assert!(node(&tree, "queue-download").is_some());
        assert!(node(&tree, "match-decision").is_some());
        let json = tree.to_string();
        assert!(json.contains("Auto-accepted"));
        assert!(
            json.contains("FLOOR 60") || json.contains("Floor 60") || json.contains("floor of 60")
        );
    }

    #[test]
    fn rate_capped_scene_renders_waiting_label_and_rate_banner() {
        let runtime = render("rate-capped");
        let tree = runtime.accessibility_json();
        let json = tree.to_string();
        assert!(json.contains("Waiting for rate window"));
        assert!(json.contains("50 of 50") || json.contains("50 of 50 starts"));
    }

    #[test]
    fn library_empty_cta_is_the_connect_spotify_button() {
        let runtime = render("library-empty");
        let tree = runtime.accessibility_json();
        assert!(node(&tree, "connect-spotify").is_some());
        let json = tree.to_string();
        assert!(json.contains("Connect Spotify"));
    }

    #[test]
    fn collection_tracks_scene_renders_tracks_and_match_idle_cta() {
        let runtime = render("collection-tracks");
        let tree = runtime.accessibility_json();
        assert!(node(&tree, "find-matches").is_some());
        assert!(node(&tree, "track-open-t01").is_some());
        assert!(node(&tree, "track-match-t01").is_some());
    }
}
