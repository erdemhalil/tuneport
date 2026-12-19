//! Pure view functions for the Tuneport shell.
//!
//! `view` reads one [`AppState`] and returns the element tree; all handlers
//! mutate state through closures. Rune-kit primitives (`SplitView`, `Sidebar`,
//! `SidebarRow`, `Toolbar`, `Badge`, `Button`, `Link`, …) do the widget work.

mod icons;
mod jobs;
mod library;
mod settings;

use rune::{Cx, El, Icon, col, el, icon, row, text};
use rune_kit::shell::{Sidebar, SidebarRow, SplitView, Toolbar};
use rune_kit::{Badge, BadgeVariant, Divider, Kit};

use crate::state::{AppState, Section, SpotifyState};
use crate::theme;

/// Root view: flat shell with the navigation sidebar, in-panel toolbar, the
/// selected section, and the overlay layer (empty in M6a; toasts land in M6b).
pub fn view(state: &AppState, cx: &mut Cx<AppState>) -> El {
    let k = theme::kit();
    let content = match state.section {
        Section::Library => library::view(state, &k),
        Section::Jobs => jobs::view(state, &k),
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

    let body = col()
        .key("tuneport-root")
        .w_full()
        .h_full()
        .fill(k.c.bg_deep)
        .child(shell);

    rune_kit::root(body, std::iter::empty::<El>())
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
        .on_select(move |state: &mut AppState, _| state.section = section)
        .build(k)
        .key(key)
}

fn jobs_row(state: &AppState, k: &Kit) -> El {
    let waiting = state.pending_approvals();
    let mut row = SidebarRow::new("Jobs")
        .icon(&icons::JOBS)
        .height(32.0)
        .selected(state.section == Section::Jobs)
        .on_select(|state: &mut AppState, _| state.section = Section::Jobs);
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
    Toolbar::new()
        .title(state.section.title())
        .trailing(spotify_status_badge(state, k))
}

fn spotify_status_badge(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let (dot, label, a11y) = match &state.spotify {
        SpotifyState::NotConnected => (
            c.text_faint,
            "Spotify · Not connected".to_owned(),
            "Spotify: not connected".to_owned(),
        ),
        SpotifyState::Connecting => (
            c.bg_accent,
            "Spotify · Connecting…".to_owned(),
            "Spotify: connecting".to_owned(),
        ),
        SpotifyState::Connected { display_name } => {
            let name = display_name.as_deref().unwrap_or("Connected");
            (
                c.success.icon,
                format!("Spotify · {name}"),
                format!("Spotify: connected as {name}"),
            )
        }
    };
    Badge::new(label)
        .variant(BadgeVariant::Neutral)
        .a11y_label(a11y)
        .leading(el().size(6.0, 6.0).radius(3.0).fill(dot))
        .build(k)
        .key("spotify-status")
}
