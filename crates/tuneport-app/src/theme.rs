//! Tuneport's single fixed theme (`specs/07-ui.md`: one theme, no light/dark
//! toggle, deterministic snapshots).
//!
//! The kit is derived from three seed colours and then tuned for restraint:
//!
//! - **Ink + paper + one brass accent.** The page is a warm near-black
//!   (`#121211`), type is warm off-white paper (`#ece7dc`), and the single
//!   accent is muted brass (`#dfa04a`) — think hi-fi faceplates rather than
//!   neon dashboards. Surfaces are flat: no gradients, glass, or glows.
//! - **Focus uses the accent** (`PaletteFocus::Accent`) so the kit's default
//!   focus blue never becomes a second accent colour.
//! - **Two-tone shell.** The sidebar/window stays on the seed background and
//!   the main pane lifts one derived surface layer (`bg_base = layer_01`), so
//!   the flat shell's hairline does the separating work without cards.
//! - **Tighter radii, calm type.** Corners are 2–10 pt (crisper than the kit
//!   defaults), body text is Inter with slightly opened line heights, and
//!   metadata/labels use the monospace slot with letter-spaced uppercase.
//! - **Fixed appearance.** Nothing here reads `cx.system_dark()`; snapshots
//!   are identical regardless of the host's dark-mode setting.

use rune::TextStyle;
use rune::color::hex;
use rune_kit::{
    BadgeMetrics, ButtonMetrics, ButtonSkin, ButtonVariant, BySize, IconButtonMetrics, Kit,
    PaletteFocus, PaletteSeed, Radius,
};

/// Seed colours. Kept as hex constants so the palette is reviewable at a glance.
pub const BACKGROUND: &str = "#121211";
pub const FOREGROUND: &str = "#ece7dc";
pub const ACCENT: &str = "#dfa04a";

/// Builds the fixed Tuneport [`Kit`]. Cheap enough to call from `view`.
pub fn kit() -> Kit {
    let seed = PaletteSeed {
        bg: hex(BACKGROUND).expect("BACKGROUND is a valid hex colour"),
        fg: hex(FOREGROUND).expect("FOREGROUND is a valid hex colour"),
        accent: hex(ACCENT).expect("ACCENT is a valid hex colour"),
    };
    let mut k = Kit::from_palette_focus(seed, PaletteFocus::Accent);
    let c = &mut k.c;

    // The main pane sits one derived surface layer above the sidebar/window.
    c.bg_base = c.layer_01;
    // Neutral buttons (filled with the seed foreground's dark partner) get a
    // slightly raised surface so they stay visible on the lifted main pane.
    c.bg_button_neutral = c.layer_02;

    // Crisper corners than the kit defaults (2 / 3 / 5 / 7 / 10 pt).
    k.radius = Radius {
        xs: 2.0,
        sm: 3.0,
        md: 5.0,
        lg: 7.0,
        xl: 10.0,
    };

    // Inter with slightly opened line heights; small labels stay compact.
    let mut ty = k.ty;
    ty.ui = TextStyle::new(13.0, 400.0).lh(20.0);
    ty.ui_medium = TextStyle {
        weight: 500.0,
        ..ty.ui
    };
    ty.ui_compact = ty.ui.lh(17.0);
    ty.small = TextStyle::new(11.0, 400.0).lh(15.0);
    ty.small_medium = TextStyle::new(11.0, 500.0).lh(15.0);
    ty.body = TextStyle::new(14.0, 400.0).lh(21.0);
    ty.body_medium = TextStyle::new(14.0, 500.0).lh(21.0);
    k.ty = ty;

    // Slightly roomier controls than the kit's AppKit-density defaults so the
    // empty-state CTA and toolbar pills feel deliberate at 1280×800.
    let button = |height: f32, padding_x: f32, radius: f32, icon: f32| ButtonMetrics {
        height,
        padding_x,
        radius,
        icon,
    };
    k.metrics.button = Some(BySize {
        mini: button(18.0, 8.0, k.radius.xs, 12.0),
        small: button(22.0, 10.0, k.radius.sm, 14.0),
        regular: button(28.0, 12.0, k.radius.md, 16.0),
        large: button(32.0, 14.0, k.radius.md, 16.0),
        extra_large: button(36.0, 18.0, k.radius.lg, 18.0),
    });
    let icon_button = |size: f32, radius: f32, icon: f32| IconButtonMetrics { size, radius, icon };
    k.metrics.icon_button = Some(BySize {
        mini: icon_button(18.0, k.radius.xs, 12.0),
        small: icon_button(22.0, k.radius.sm, 14.0),
        regular: icon_button(28.0, k.radius.md, 16.0),
        large: icon_button(32.0, k.radius.md, 16.0),
        extra_large: icon_button(36.0, k.radius.lg, 18.0),
    });
    // A crisp, ticket-like count pill (rectangular corners from radius.xs).
    k.metrics.badge = Some(BadgeMetrics {
        height: 18.0,
        padding_x: 5.0,
        radius: k.radius.xs,
        border_width: 1.0,
    });

    k
}

/// Empty-state / page display headline: 32/38 semibold, tightened tracking.
pub fn display() -> TextStyle {
    TextStyle::new(32.0, 600.0).lh(38.0).tracking(-0.4)
}

/// Screen heading inside a scrolling pane: 26/32 semibold.
pub fn title() -> TextStyle {
    TextStyle::new(26.0, 600.0).lh(32.0).tracking(-0.3)
}

/// Section heading inside content panes: 20/26 semibold.
pub fn heading() -> TextStyle {
    TextStyle::new(20.0, 600.0).lh(26.0).tracking(-0.2)
}

/// Lead body copy: 15/23 regular.
pub fn body_lg() -> TextStyle {
    TextStyle::new(15.0, 400.0).lh(23.0)
}

/// Wordmark: 15/20 semibold, tightened.
pub fn brand() -> TextStyle {
    TextStyle::new(15.0, 600.0).lh(20.0).tracking(-0.15)
}

/// Micro label in the monospace slot (use with uppercase text).
pub fn eyebrow() -> TextStyle {
    TextStyle::new(11.0, 500.0).mono().lh(16.0).tracking(1.1)
}

/// Small numeric / filename metadata in the mono slot.
pub fn mono_small() -> TextStyle {
    TextStyle::new(11.0, 500.0).mono().lh(15.0)
}

/// The one accent-filled primary button (brass fill, dark ink, no sheen or
/// shadow) used for the main action on each surface.
pub fn accent_skin(k: &Kit) -> ButtonSkin {
    let c = &k.c;
    ButtonSkin::for_variant(k, ButtonVariant::Contrast)
        .fill(c.bg_accent)
        .sheen(None)
        .shadows(Vec::new())
        .ring(None)
        .ink(c.text_contrast)
        .icon(c.text_contrast)
        .hover(c.contrast_hover)
        .pressed(c.contrast_pressed)
}
