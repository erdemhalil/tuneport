//! Small monochrome line icons drawn by Tuneport itself.
//!
//! `rune-kit` ships component glyphs (check, chevrons, close, …) but no
//! navigation catalog, so the four app-specific icons live here as simple
//! 16-unit SVGs tinted with `currentColor`. They are decorative: rows and
//! buttons carry their own accessible labels.

use rune::Icon;

/// Brand mark: a record with its label dot.
pub static RECORD: Icon = Icon {
    name: "tuneport-record",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="6.1" stroke="currentColor" stroke-width="1.35"/><circle cx="8" cy="8" r="1.8" fill="currentColor"/>"#,
};

/// Library: a record sleeve holding a disc.
pub static LIBRARY: Icon = Icon {
    name: "tuneport-library",
    view: 16.0,
    body: r#"<rect x="2.2" y="2.6" width="11.6" height="10.8" rx="1.5" stroke="currentColor" stroke-width="1.15"/><circle cx="8" cy="8" r="2.55" stroke="currentColor" stroke-width="1.15"/><circle cx="8" cy="8" r="0.65" fill="currentColor"/>"#,
};

/// Jobs: a queue of items.
pub static JOBS: Icon = Icon {
    name: "tuneport-jobs",
    view: 16.0,
    body: r#"<circle cx="3.1" cy="4.4" r="0.8" fill="currentColor"/><path d="M5.6 4.4H13M5.6 8H13M5.6 11.6H10.2" stroke="currentColor" stroke-width="1.15" stroke-linecap="round"/>"#,
};

/// Settings: two horizontal sliders.
pub static SETTINGS: Icon = Icon {
    name: "tuneport-settings",
    view: 16.0,
    body: r#"<path d="M2.5 5H4.4M7.6 5H13.5M2.5 11H8.2M11.4 11H13.5" stroke="currentColor" stroke-width="1.15" stroke-linecap="round"/><circle cx="6" cy="5" r="1.6" stroke="currentColor" stroke-width="1.15"/><circle cx="9.8" cy="11" r="1.6" stroke="currentColor" stroke-width="1.15"/>"#,
};

/// Liked Songs: a small heart.
pub static HEART: Icon = Icon {
    name: "tuneport-heart",
    view: 16.0,
    body: r#"<path d="M8 13.2S2.9 10.1 2.9 6.4A2.75 2.75 0 0 1 8 4.7a2.75 2.75 0 0 1 5.1 1.7C13.1 10.1 8 13.2 8 13.2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round"/>"#,
};
