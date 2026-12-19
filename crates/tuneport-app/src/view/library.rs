//! Library screen. M6a renders the empty / not-connected state; M6b adds the
//! connected collections page, track list, and match panel.

use rune::{El, col, el, row, text};
use rune_kit::{
    Button, ButtonSkin, ButtonVariant, ControlSize, Kit, Link, LinkUnderline, LinkVariant,
};

use crate::state::{AppState, Section};
use crate::theme;

pub fn view(state: &AppState, k: &Kit) -> El {
    let c = &k.c;

    let mut intro = col()
        .key("library-intro")
        .w(420.0)
        .shrink()
        .child(
            el()
                .key("intro-rule")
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
                .mt(20.0),
        )
        .child(
            text("Connect Spotify and your Liked Songs and playlists land here — ready to match, port, and keep.")
                .key("body")
                .font(theme::body_lg())
                .color(c.text_muted)
                .wrap()
                .mt(12.0),
        )
        .child(
            row()
                .key("actions")
                .gap(10.0)
                .center_y()
                .mt(26.0)
                .child(connect_spotify_button(k)),
        );

    if state.config.spotify_client_id.trim().is_empty() {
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
        .px(48.0)
        .py(40.0)
        .items_center()
        .justify_center()
        .child(
            row()
                .key("library-empty")
                .w_fit()
                .gap(48.0)
                .center_y()
                .child(intro)
                .child(record_sleeve(k)),
        )
}

fn connect_spotify_button(k: &Kit) -> El {
    let accent_skin = ButtonSkin::for_variant(k, ButtonVariant::Contrast)
        .fill(k.c.bg_accent)
        .sheen(None)
        .shadows(Vec::new())
        .ring(None)
        .ink(k.c.text_contrast)
        .icon(k.c.text_contrast)
        .hover(k.c.contrast_hover)
        .pressed(k.c.contrast_pressed);

    Button::new("Connect Spotify")
        .control_size(ControlSize::Large)
        .skin(accent_skin)
        .on_press(|state: &mut AppState| {
            // Spotify PKCE starts from the background task in M6b; first-run
            // setup needs a client ID in Settings before that can succeed.
            state.section = Section::Settings;
        })
        .build(k)
        .key("connect-spotify")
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
