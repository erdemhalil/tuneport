//! Pure view functions for the Tuneport shell.
//!
//! `view` reads one [`AppState`] and returns the element tree; all handlers
//! mutate state through closures. Rune-kit primitives (`SplitView`,
//! `Sidebar`, `SidebarRow`, `Toolbar`, `Badge`, `Button`, `Link`,
//! `TextInput`, `Field`, `Checkbox`, `Dialog`, `Toast`, …) do the widget work.

mod icons;
mod jobs;
mod library;
mod settings;

use rune::color::hex;
use rune::{Color, Cx, El, Icon, SurfaceFit, col, el, icon, row, text};
use rune_kit::glyphs;
use rune_kit::shell::{Sidebar, SidebarRow, SplitView, Toolbar};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Divider, Kit, Toast as KitToast,
    ToastRegion,
};
use tuneport_core::Initiator;

use crate::state::{AppState, Section, SpotifyState, Toast, ToastTone};
use crate::theme;

/// Horizontal page inset shared by the toolbar title and every screen body.
pub(crate) const PAGE_PAD_X: f32 = 40.0;
/// Vertical page inset inside the main pane (below the toolbar).
pub(crate) const PAGE_PAD_Y: f32 = 28.0;

/// Root view: flat shell with the navigation sidebar, left-aligned toolbar,
/// selected section, and the root overlay layer (dialogs + toasts).
pub fn view(state: &AppState, cx: &mut Cx<AppState>) -> El {
    let k = theme::kit();
    let mut layer: Vec<El> = Vec::new();
    let content = match state.section {
        Section::Library => library::view(state, &k),
        Section::Jobs => jobs::view(state, &k, &mut layer),
        Section::Settings => settings::view(state, &k),
    };

    let shell = SplitView::new(content)
        .sidebar(
            &state.sidebar,
            |state: &mut AppState| &mut state.sidebar,
            sidebar(state, &k),
        )
        .toolbar(toolbar(state, &k))
        .flat_main(true)
        .titlebar(false)
        .hide_sidebar_toggle()
        .toolbar_in_panel()
        .sidebar_padding(0.0, 0.0)
        .reduced_motion(cx.is_reduced_motion())
        .build(&k);

    if let Some(toast) = &state.toast {
        layer.push(toast_overlay(toast, &k));
    }

    let body = col()
        .key("tuneport-root")
        .w_full()
        .h_full()
        .fill(k.c.bg_deep)
        .child(shell);

    rune_kit::root(body, layer)
}

fn sidebar(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let brand = row()
        .key("brand")
        .h(24.0)
        .gap(8.0)
        .center_y()
        .child(
            icon(&icons::RECORD, 17.0)
                .key("brand-mark")
                .color(c.bg_accent)
                .a11y_hidden(),
        )
        .child(
            text("Tuneport")
                .key("brand-name")
                .font(theme::brand())
                .color(c.text_base),
        );

    Sidebar::new()
        .label("Sections")
        .inset(10.0)
        .header_padding(18.0, 14.0)
        .header_gap(0.0)
        .row_gap(2.0)
        .header(brand)
        .child(nav_row(
            state,
            k,
            Section::Library,
            "Library",
            &icons::LIBRARY,
            "nav-library",
        ))
        .child(jobs_row(state, k))
        .footer(
            col()
                .w_full()
                .gap(8.0)
                .child(Divider::horizontal().build(k).key("sidebar-rule"))
                .child(nav_row(
                    state,
                    k,
                    Section::Settings,
                    "Settings",
                    &icons::SETTINGS,
                    "nav-settings",
                )),
        )
        .build(k)
}

fn nav_row(
    state: &AppState,
    k: &Kit,
    section: Section,
    label: &'static str,
    glyph: &'static Icon,
    key: &'static str,
) -> El {
    SidebarRow::new(label)
        .icon(glyph)
        .height(32.0)
        .selected(state.section == section)
        .on_select(move |state: &mut AppState, _| {
            state.section = section;
            state.reject_dialog = None;
        })
        .build(k)
        .key(key)
}

fn jobs_row(state: &AppState, k: &Kit) -> El {
    let waiting = state.pending_approvals();
    let mut row = SidebarRow::new("Jobs")
        .icon(&icons::JOBS)
        .height(32.0)
        .selected(state.section == Section::Jobs)
        .on_select(|state: &mut AppState, _| {
            state.section = Section::Jobs;
            state.reject_dialog = None;
        });
    if waiting > 0 {
        // The approval inbox is reachable from every screen: a persistent
        // accent count sits on the Jobs row whenever anything waits.
        row = row.trailing(
            Badge::new(waiting.to_string())
                .variant(BadgeVariant::Accent)
                .mono()
                .a11y_label(format!("{waiting} waiting for approval"))
                .build(k)
                .key("approvals-badge"),
        );
    }
    row.build(k).key("nav-jobs")
}

fn toolbar(state: &AppState, k: &Kit) -> Toolbar {
    let title = row()
        .key("toolbar-title")
        .h_full()
        .center_y()
        .pl(28.0)
        .child(
            text(state.section.title())
                .key("title-text")
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        );
    let trailing = row()
        .key("toolbar-trailing")
        .h_full()
        .center_y()
        .pr(28.0)
        .child(spotify_status_badge(state, k));
    Toolbar::new()
        .label(state.section.title())
        .leading(title)
        .trailing(trailing)
}

fn spotify_status_badge(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let (dot, label, a11y) = match state.spotify {
        SpotifyState::NotConnected => (
            c.text_muted,
            "Spotify · Not connected".to_owned(),
            "Spotify: not connected".to_owned(),
        ),
        SpotifyState::Connecting => (
            c.bg_accent,
            "Spotify · Connecting…".to_owned(),
            "Spotify: connecting".to_owned(),
        ),
        SpotifyState::Connected => (
            c.success.icon,
            "Spotify · Connected".to_owned(),
            "Spotify: connected".to_owned(),
        ),
    };
    Badge::new(label)
        .variant(BadgeVariant::Neutral)
        .a11y_label(a11y)
        .leading(el().key("status-dot").size(6.0, 6.0).radius(3.0).fill(dot))
        .build(k)
        .key("spotify-status")
}

fn toast_overlay(toast: &Toast, k: &Kit) -> El {
    let (icon, role) = match toast.tone {
        ToastTone::Success => (&glyphs::CIRCLE_CHECK, "status"),
        ToastTone::Info => (&glyphs::INFO, "status"),
        ToastTone::Warning => (&glyphs::WARNING, "status"),
        ToastTone::Error => (&glyphs::WARNING, "alert"),
    };
    let mut kit_toast = KitToast::new("app-toast", toast.title.clone())
        .role(role)
        .icon(k, icon)
        .width(360.0)
        .wrap_title(true)
        .on_close(|state: &mut AppState| state.toast = None);
    if let Some(detail) = &toast.detail {
        kit_toast = kit_toast.description(detail.clone());
    }
    ToastRegion::new()
        .pin(None, None, Some(28.0), Some(24.0))
        .toast(kit_toast.build(k))
        .build(k)
        .key("toast-region")
}

// -------------------------------------------------------------------------
// Shared visual helpers
// -------------------------------------------------------------------------

/// Eyebrow label with the short brass rule used at the top of every screen.
pub(crate) fn eyebrow(label: &str, k: &Kit) -> El {
    row()
        .key("eyebrow")
        .gap(10.0)
        .center_y()
        .child(
            el().key("eyebrow-rule")
                .w(22.0)
                .h(2.0)
                .radius(1.0)
                .fill(k.c.bg_accent),
        )
        .child(
            text(label.to_uppercase())
                .key("eyebrow-label")
                .font(theme::eyebrow())
                .color(k.c.text_muted),
        )
}

/// The accent-filled primary button shared across screens.
pub(crate) fn primary_button(label: impl Into<String>, k: &Kit) -> Button {
    Button::new(label).skin(theme::accent_skin(k))
}

/// Secondary button styling: quiet outline.
pub(crate) fn secondary_button(label: impl Into<String>, _k: &Kit) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
}

/// Formats a millisecond duration as `m:ss` (presentation only).
pub(crate) fn format_duration_ms(duration_ms: u64) -> String {
    let total_seconds = duration_ms / 1000;
    format!("{}:{:02}", total_seconds / 60, total_seconds % 60)
}

fn placeholder_tone(name: &str) -> Color {
    let hash = name.bytes().fold(2_166_136_261u32, |acc, byte| {
        (acc ^ u32::from(byte)).wrapping_mul(16_777_619)
    });
    const TONES: [&str; 4] = ["#2b3a3a", "#3f312c", "#343149", "#3b3c29"];
    hex(TONES[(hash % TONES.len() as u32) as usize]).unwrap_or(Color::TRANSPARENT)
}

/// Album/playlist cover: decoded image when available, otherwise a quiet
/// procedural sleeve placeholder derived from the name. The image is layered
/// over the placeholder so it appears as soon as the decode finishes.
pub(crate) fn cover(
    state: &AppState,
    url: Option<&str>,
    name: &str,
    size: f32,
    radius: f32,
    k: &Kit,
) -> El {
    let mut base = el()
        .key("cover")
        .size(size, size)
        .radius(radius)
        .fill(placeholder_tone(name))
        .clip_rounded(radius)
        .center()
        .child(
            el().key("cover-motif")
                .size(size * 0.46, size * 0.46)
                .radius(size * 0.23)
                .border(1.0, k.c.text_base.alpha(0.16))
                .center()
                .child(
                    el().size(size * 0.12, size * 0.12)
                        .radius(size * 0.06)
                        .fill(k.c.text_base.alpha(0.22)),
                ),
        );
    if let Some(image) = url.and_then(|url| state.art.get(url)) {
        base = base.child(
            el().key("cover-art")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .radius(radius)
                .pixels_fit(image.pixels(), SurfaceFit::Fill),
        );
    }
    base
}

/// Initiator chip on approval rows: accent-tinted for Agent, neutral for Human.
pub(crate) fn initiator_badge(initiator: Initiator, k: &Kit) -> El {
    let label = match initiator {
        Initiator::Human => "Human",
        Initiator::Agent => "Agent",
    };
    let badge = match initiator {
        Initiator::Human => Badge::new(label).variant(BadgeVariant::Neutral).mono(),
        Initiator::Agent => Badge::new(label)
            .variant(BadgeVariant::Neutral)
            .mono()
            .colors(
                k.c.bg_accent.alpha(0.14),
                k.c.text_accent,
                Some(k.c.bg_accent.alpha(0.38)),
            ),
    };
    badge.a11y_label(format!("Initiated by {label}")).build(k)
}
