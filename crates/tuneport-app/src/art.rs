//! Deterministic abstract cover art for scenes and seeded libraries.
//!
//! Every cover is a tiny self-contained SVG (flat shapes, no gradients, no
//! external references) rasterized through Rune's `ImageCache` exactly like
//! real album art. Style and palette are derived from the seed index so scenes
//! stay byte-for-byte reproducible without shipping copyrighted artwork.

/// A 256x256 flat-shape album cover for `seed`.
pub fn scene_cover_svg(seed: u32) -> String {
    let style = seed % 8;
    let palette = ((seed / 8) * 3 + seed * 5) % 8;
    let p = PALETTES[palette as usize];
    let body = match style {
        0 => format!(
            r##"<rect width="256" height="256" fill="{bg}"/><circle cx="128" cy="98" r="56" fill="{a}"/><rect y="164" width="256" height="92" fill="{b}"/><rect x="28" y="60" width="34" height="3" fill="{c}"/><rect x="194" y="178" width="34" height="3" fill="{c}"/>"##,
            bg = p[0],
            a = p[1],
            b = p[2],
            c = p[3]
        ),
        1 => format!(
            r##"<rect width="256" height="256" fill="{bg}"/><circle cx="128" cy="128" r="86" fill="none" stroke="{a}" stroke-width="12"/><circle cx="128" cy="128" r="60" fill="{b}"/><circle cx="128" cy="128" r="36" fill="none" stroke="{bg}" stroke-width="8"/><circle cx="128" cy="128" r="12" fill="{c}"/><rect x="20" y="20" width="18" height="18" fill="{c}"/>"##,
            bg = p[0],
            a = p[1],
            b = p[2],
            c = p[3]
        ),
        2 => format!(
            r##"<rect width="256" height="256" fill="{bg}"/><polygon points="0,158 256,38 256,98 0,218" fill="{a}"/><polygon points="0,228 256,108 256,132 0,252" fill="{b}"/><circle cx="206" cy="66" r="28" fill="{c}"/>"##,
            bg = p[0],
            a = p[1],
            b = p[2],
            c = p[3]
        ),
        3 => format!(
            r##"<rect width="256" height="256" fill="{bg}"/><path d="M26 214 A102 102 0 0 1 230 214" fill="none" stroke="{a}" stroke-width="14"/><path d="M60 214 A68 68 0 0 1 196 214" fill="none" stroke="{b}" stroke-width="14"/><path d="M94 214 A34 34 0 0 1 162 214 Z" fill="{c}"/><rect x="0" y="214" width="256" height="42" fill="{bg}"/>"##,
            bg = p[0],
            a = p[1],
            b = p[2],
            c = p[3]
        ),
        4 => {
            let fills = [p[1], p[2], p[3], p[0]];
            let mut out = format!(r##"<rect width="256" height="256" fill="{}"/>"##, p[0]);
            let pattern = [1usize, 0, 2, 3, 2, 3, 1, 0, 0, 1, 3, 2, 3, 2, 0, 1];
            for (i, fill_idx) in pattern.iter().enumerate() {
                let col = i % 4;
                let row = i / 4;
                let x = 24 + col * 54;
                let y = 24 + row * 54;
                out.push_str(&format!(
                    r##"<rect x="{x}" y="{y}" width="46" height="46" rx="4" fill="{}"/>"##,
                    fills[*fill_idx]
                ));
            }
            out
        }
        5 => {
            let mut out = format!(r##"<rect width="256" height="256" fill="{}"/>"##, p[0]);
            for (i, (x, y)) in [
                (128.0, 58.0),
                (178.0, 88.0),
                (198.0, 138.0),
                (178.0, 188.0),
                (128.0, 208.0),
                (78.0, 188.0),
                (58.0, 138.0),
                (78.0, 88.0),
            ]
            .into_iter()
            .enumerate()
            {
                let fill = if i % 2 == 0 { p[1] } else { p[2] };
                out.push_str(&format!(
                    r##"<circle cx="{x}" cy="{y}" r="38" fill="{fill}"/>"##
                ));
            }
            out.push_str(&format!(
                r##"<circle cx="128" cy="128" r="34" fill="{}"/><circle cx="128" cy="128" r="9" fill="{}"/>"##,
                p[0], p[3]
            ));
            out
        }
        6 => format!(
            r##"<rect width="256" height="256" fill="{bg}"/><circle cx="184" cy="66" r="34" fill="{c}"/><path d="M0 132 C40 112 72 152 128 132 S216 112 256 132 V176 C216 156 184 196 128 176 S40 156 0 176 Z" fill="{a}"/><path d="M0 196 C40 176 72 216 128 196 S216 176 256 196 V226 C216 206 184 246 128 226 S40 206 0 226 Z" fill="{b}"/>"##,
            bg = p[0],
            a = p[1],
            b = p[2],
            c = p[3]
        ),
        _ => format!(
            r##"<rect width="256" height="256" fill="{bg}"/><rect x="24" y="24" width="132" height="208" rx="12" fill="{a}"/><circle cx="188" cy="86" r="42" fill="{b}"/><rect x="160" y="148" width="72" height="84" rx="8" fill="{c}"/><rect x="52" y="180" width="76" height="8" rx="4" fill="{bg}"/><rect x="52" y="196" width="48" height="8" rx="4" fill="{bg}"/>"##,
            bg = p[0],
            a = p[1],
            b = p[2],
            c = p[3]
        ),
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256" viewBox="0 0 256 256">{body}</svg>"##
    )
}

const PALETTES: [[&str; 4]; 8] = [
    ["#c96f4a", "#efe3cf", "#1f2a2e", "#dfa04a"],
    ["#24504e", "#efe3cf", "#d98a5f", "#dfa04a"],
    ["#d9b45b", "#231f1c", "#efe3cf", "#a6503a"],
    ["#3c3a58", "#efe3cf", "#d98a5f", "#9aa88f"],
    ["#5f7251", "#f1e8d6", "#231f1c", "#d9b45b"],
    ["#1d282c", "#dfa04a", "#efe3cf", "#c96f4a"],
    ["#e9dfcb", "#231f1c", "#c96f4a", "#3c3a58"],
    ["#7a3d30", "#f1e8d6", "#d9b45b", "#1f2a2e"],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_are_deterministic_distinct_and_self_contained() {
        let first = scene_cover_svg(0);
        assert_eq!(first, scene_cover_svg(0));
        assert!(first.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert_eq!(first.matches("http").count(), 1);
        assert!(!first.contains("Gradient"));
        let mut seen = Vec::new();
        for seed in 0..13 {
            let svg = scene_cover_svg(seed);
            assert!(!seen.contains(&svg), "seed {seed} repeats an earlier cover");
            assert_ne!(
                svg,
                scene_cover_svg(seed + 1),
                "seed {seed} looks like seed {}",
                seed + 1
            );
            seen.push(svg);
        }
    }
}
