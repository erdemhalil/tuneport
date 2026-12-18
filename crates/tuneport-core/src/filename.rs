//! Filename heuristics (charter parity P1–P3).
//!
//! Ported from `src/utils/filename.ts` and `buildFilename` in
//! `src/server/workers/downloadWorker.ts`, per `specs/03-matching.md` Part A.
//! All functions are pure and synchronous.

use std::sync::LazyLock;

use regex::Regex;

/// Feat markers in TS precedence order: the first marker contained in the
/// title (ASCII-case-insensitively) splits the title; later markers remain
/// part of the featured-artist text.
const FEAT_MARKERS: [&str; 4] = [" feat.", " ft.", "(feat.", "(ft."];

/// Metadata keywords in the TS regex's alternation order.
const METADATA_KEYWORDS: &str = "official|audio|video|lyrics|lyric|visualizer|mv|music video|official music video|official video|hd|4k|8k";

/// ECMAScript `\s` character class. It differs from Rust's Unicode `\s` at
/// U+0085 (not JS whitespace) and U+FEFF (JS whitespace), so spell it out.
const JS_WS: &str = r"[\t\n\x0B\f\r \u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";

/// `/\s*[\[(](keywords)[^\])]*[\])]/gi` from `sanitizeTrackFilename`.
static BRACKET_METADATA: LazyLock<Regex> = LazyLock::new(|| {
    let pattern = format!(r"(?i){JS_WS}*[\[(](?:{METADATA_KEYWORDS})[^\])]*[\])]");
    Regex::new(&pattern).expect("bracket metadata regex must compile")
});

/// `/\s*[-–—]\s*(keywords)\b.*$/i` from `sanitizeTrackFilename`.
///
/// `(?-u:\b)` keeps the boundary ASCII like JS `\b` (Rust's default `\b` is
/// Unicode-aware). The trailing class is JS `.` (which excludes all line
/// terminators, unlike Rust `.` which excludes only `\n`).
static DASH_METADATA: LazyLock<Regex> = LazyLock::new(|| {
    let pattern = format!(
        r"(?i){JS_WS}*[-–—]{JS_WS}*(?:{METADATA_KEYWORDS})(?-u:\b)[^\n\r\u{{2028}}\u{{2029}}]*$"
    );
    Regex::new(&pattern).expect("dash metadata regex must compile")
});

/// Extracts featured artists (`feat.`/`ft.` variants) from a song title and
/// merges them into the artist list (charter parity P1; spec 03 rules 1–4).
///
/// Returns the merged artists and the cleaned title. The input artist list is
/// never mutated; featured artists are deduplicated case-insensitively while
/// preserving order.
///
/// Quirks preserved from TS `extractFeaturedArtists`:
/// - markers are tried in `FEAT_MARKERS` order, not by position in the title;
/// - JS split semantics: split on *all* occurrences of the marker, use the
///   segment before the first occurrence as the title and the segment between
///   the first and second occurrence as the featured part;
/// - if no featured artist names survive (e.g. `"Song feat. "`), the original
///   title is returned untrimmed.
pub fn extract_featured_artists(
    song_artists: &[String],
    song_title: &str,
) -> (Vec<String>, String) {
    let mut extracted: Vec<String> = Vec::new();
    let mut title = song_title;

    for marker in FEAT_MARKERS {
        let parts = split_ascii_case_insensitive(song_title, marker);
        if parts.len() > 1 {
            title = js_trim(parts[0]);
            let featured_part = parts[1];

            // TS: remove ")" everywhere, split on /,\s*|&\s*/, trim, drop empties.
            // Splitting on the delimiter characters and trimming each piece is
            // equivalent because the trailing whitespace the JS regex consumes
            // would be trimmed away anyway.
            extracted.extend(
                featured_part
                    .replace(')', "")
                    .split([',', '&'])
                    .map(js_trim)
                    .filter(|artist| !artist.is_empty())
                    .map(str::to_owned),
            );
            break; // Only the first marker found in FEAT_MARKERS order splits.
        }
    }

    // Empty-feat quirk: no extracted artists means the title stays original
    // (not the trimmed split prefix).
    let title = if extracted.is_empty() {
        song_title.to_owned()
    } else {
        title.to_owned()
    };

    // Merge into a copy; dedupe case-insensitively preserving order.
    let mut merged_artists = song_artists.to_vec();
    for artist in extracted {
        let artist_lower = artist.to_lowercase();
        let exists = merged_artists
            .iter()
            .any(|existing| existing.to_lowercase() == artist_lower);
        if !exists {
            merged_artists.push(artist);
        }
    }

    (merged_artists, title)
}

/// Sanitizes a string for use in a track filename (charter parity P2; spec 03
/// rules 5–6).
///
/// Applies the TS replacements in order:
/// 1. strip filesystem-illegal characters `\ / : * ? " < > |`;
/// 2. (the TS curly-quote replace is an ASCII-apostrophe no-op and is skipped);
/// 3. replace `&` with `and`;
/// 4. strip bracketed metadata keywords (all occurrences, case-insensitive);
/// 5. strip the first dash-prefixed metadata suffix to end of string;
/// 6. collapse JS whitespace runs to a single space;
/// 7. trim JS whitespace;
/// 8. strip trailing dots.
pub fn sanitize_track_filename(value: &str) -> String {
    let stripped_illegal: String = value.chars().filter(|&c| !is_illegal(c)).collect();
    let replaced_ampersand = stripped_illegal.replace('&', "and");
    let without_brackets = BRACKET_METADATA.replace_all(&replaced_ampersand, "");
    let without_dash = DASH_METADATA.replace(&without_brackets, "");
    let collapsed = collapse_js_whitespace(&without_dash);
    let trimmed = js_trim(&collapsed);
    trimmed.trim_end_matches('.').to_owned()
}

/// Builds the MP3 filename for a download (charter parity P3; spec 03 rule 7).
///
/// Port of `buildFilename` in `src/server/workers/downloadWorker.ts`:
/// - `all_artists` empty falls back to `[artist_name]`;
/// - featured artists are extracted from `track_name` and merged into the list;
/// - title and each artist are sanitized; empty sanitized artists are dropped;
/// - artists are joined with `", "`;
/// - when the artist prefix is enabled and the joined artist list is non-empty,
///   the result is `"{artists} - {title}.mp3"`, else `"{title}.mp3"`.
///
/// `use_artist_in_filename` mirrors the TS optional field
/// `useArtistInFilename ?? true`: `None` (or `Some(true)`) includes the artist
/// prefix, `Some(false)` omits it.
pub fn build_mp3_filename(
    track_name: &str,
    artist_name: &str,
    all_artists: &[String],
    use_artist_in_filename: Option<bool>,
) -> String {
    let initial_artists: Vec<String> = if all_artists.is_empty() {
        vec![artist_name.to_owned()]
    } else {
        all_artists.to_vec()
    };
    let (final_artists, processed_title) = extract_featured_artists(&initial_artists, track_name);

    let safe_track_name = sanitize_track_filename(&processed_title);
    let safe_artists = final_artists
        .iter()
        .map(|artist| sanitize_track_filename(artist))
        .filter(|artist| !artist.is_empty())
        .collect::<Vec<_>>()
        .join(", ");

    let include_artist = use_artist_in_filename.unwrap_or(true);
    if include_artist && !safe_artists.is_empty() {
        format!("{safe_artists} - {safe_track_name}.mp3")
    } else {
        format!("{safe_track_name}.mp3")
    }
}

fn is_illegal(c: char) -> bool {
    matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

/// ECMAScript whitespace predicate (WhiteSpace + LineTerminator), matching
/// both JS `\s` and `String.prototype.trim`.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_whitespace)
}

fn collapse_js_whitespace(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut previous_was_whitespace = false;
    for c in value.chars() {
        if is_js_whitespace(c) {
            if !previous_was_whitespace {
                out.push(' ');
                previous_was_whitespace = true;
            }
        } else {
            out.push(c);
            previous_was_whitespace = false;
        }
    }
    out
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    (0..=haystack.len() - needle.len())
        .find(|&index| haystack[index..index + needle.len()].eq_ignore_ascii_case(needle))
}

fn split_ascii_case_insensitive<'a>(value: &'a str, marker: &str) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let mut start = 0;
    while let Some(offset) = find_ascii_case_insensitive(&value[start..], marker) {
        let match_start = start + offset;
        parts.push(&value[start..match_start]);
        start = match_start + marker.len();
    }
    parts.push(&value[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artists(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn extract(song_artists: &[&str], song_title: &str) -> (Vec<String>, String) {
        extract_featured_artists(&artists(song_artists), song_title)
    }

    fn build(
        track_name: &str,
        artist_name: &str,
        all_artists: &[&str],
        use_artist_in_filename: Option<bool>,
    ) -> String {
        build_mp3_filename(
            track_name,
            artist_name,
            &artists(all_artists),
            use_artist_in_filename,
        )
    }

    // ---------------------------------------------------------------------
    // Parity with src/utils/filename.test.ts: extractFeaturedArtists
    // ---------------------------------------------------------------------

    /// TS: "extracts feat. artists from title" — src/utils/filename.test.ts
    #[test]
    fn ts_extracts_feat_artists_from_title() {
        let (artists_out, title) = extract(&["Artist1"], "Song feat. Artist2");
        assert_eq!(artists_out, artists(&["Artist1", "Artist2"]));
        assert_eq!(title, "Song");
    }

    /// TS: "extracts ft. artists from title" — src/utils/filename.test.ts
    #[test]
    fn ts_extracts_ft_artists_from_title() {
        let (artists_out, title) = extract(&["Artist1"], "Song ft. Artist2");
        assert_eq!(artists_out, artists(&["Artist1", "Artist2"]));
        assert_eq!(title, "Song");
    }

    /// TS: "extracts parenthesized feat. artists" — src/utils/filename.test.ts
    #[test]
    fn ts_extracts_parenthesized_feat_artists() {
        let (artists_out, title) = extract(&["Artist1"], "Song (feat. Artist2)");
        assert_eq!(artists_out, artists(&["Artist1", "Artist2"]));
        assert_eq!(title, "Song");
    }

    /// TS: "extracts multiple featured artists separated by comma and ampersand"
    /// — src/utils/filename.test.ts
    #[test]
    fn ts_extracts_multiple_featured_artists_separated_by_comma_and_ampersand() {
        let (artists_out, title) = extract(&["Artist1"], "Song feat. Artist2, Artist3 & Artist4");
        assert_eq!(
            artists_out,
            artists(&["Artist1", "Artist2", "Artist3", "Artist4"])
        );
        assert_eq!(title, "Song");
    }

    /// TS: "returns original title and artists when no featured artists"
    /// — src/utils/filename.test.ts
    #[test]
    fn ts_returns_original_title_and_artists_when_no_featured_artists() {
        let (artists_out, title) = extract(&["Artist1"], "Normal Song");
        assert_eq!(artists_out, artists(&["Artist1"]));
        assert_eq!(title, "Normal Song");
    }

    /// TS: "prevents duplicate artists (case-insensitive)" — src/utils/filename.test.ts
    #[test]
    fn ts_prevents_duplicate_artists_case_insensitive() {
        let (artists_out, title) = extract(&["Artist1", "Artist2"], "Song feat. Artist2");
        assert_eq!(artists_out, artists(&["Artist1", "Artist2"]));
        assert_eq!(title, "Song");
    }

    /// TS: "handles case-insensitive feat matching" — src/utils/filename.test.ts
    #[test]
    fn ts_handles_case_insensitive_feat_matching() {
        let (artists_out, title) = extract(&["artist1"], "Song FEAT. Artist2");
        assert_eq!(artists_out, artists(&["artist1", "Artist2"]));
        assert_eq!(title, "Song");
    }

    /// TS: "does not mutate the input array" — src/utils/filename.test.ts
    #[test]
    fn ts_does_not_mutate_the_input_array() {
        let input_artists = artists(&["Artist1"]);
        let (returned_artists, title) =
            extract_featured_artists(&input_artists, "Song feat. Artist2");
        // The returned Vec is an independent copy; the input is unchanged.
        assert_eq!(input_artists, artists(&["Artist1"]));
        assert_eq!(returned_artists, artists(&["Artist1", "Artist2"]));
        assert_eq!(title, "Song");
    }

    /// TS: "handles parenthesized ft. variant" — src/utils/filename.test.ts
    #[test]
    fn ts_handles_parenthesized_ft_variant() {
        let (artists_out, title) = extract(&["Artist1"], "Song (ft. Artist2)");
        assert_eq!(artists_out, artists(&["Artist1", "Artist2"]));
        assert_eq!(title, "Song");
    }

    /// TS: "only processes the first feat string found" — src/utils/filename.test.ts
    #[test]
    fn ts_only_processes_the_first_feat_string_found() {
        let (artists_out, title) = extract(&["Artist1"], "Song feat. Artist2 ft. Artist3");
        assert_eq!(title, "Song");
        assert!(artists_out.contains(&"Artist1".to_owned()));
        assert!(artists_out.contains(&"Artist2 ft. Artist3".to_owned()));
    }

    /// TS: "trims whitespace from extracted title" — src/utils/filename.test.ts
    #[test]
    fn ts_trims_whitespace_from_extracted_title() {
        let (_, title) = extract(&["Artist1"], "  Song   feat. Artist2");
        assert_eq!(title, "Song");
    }

    /// TS: "handles empty featured artist name gracefully" — src/utils/filename.test.ts
    #[test]
    fn ts_handles_empty_featured_artist_name_gracefully() {
        let (artists_out, title) = extract(&["Artist1"], "Song feat. ");
        assert_eq!(title, "Song feat. ");
        assert_eq!(artists_out, artists(&["Artist1"]));
    }

    // ---------------------------------------------------------------------
    // Parity with src/utils/filename.test.ts: sanitizeTrackFilename
    // ---------------------------------------------------------------------

    /// TS: "removes filesystem-illegal characters" — src/utils/filename.test.ts
    #[test]
    fn ts_removes_filesystem_illegal_characters() {
        assert_eq!(
            sanitize_track_filename("Song: The \"Best\""),
            "Song The Best"
        );
    }

    /// TS: "replaces & with 'and'" — src/utils/filename.test.ts
    #[test]
    fn ts_replaces_ampersand_with_and() {
        assert_eq!(sanitize_track_filename("Song & Dance"), "Song and Dance");
    }

    /// TS: "strips YouTube metadata in brackets/parens" — src/utils/filename.test.ts
    #[test]
    fn ts_strips_youtube_metadata_in_brackets_parens() {
        assert_eq!(sanitize_track_filename("Song (Official Video)"), "Song");
    }

    /// TS: "strips lyrics suffix with dash" — src/utils/filename.test.ts
    #[test]
    fn ts_strips_lyrics_suffix_with_dash() {
        assert_eq!(sanitize_track_filename("Song - Lyrics"), "Song");
    }

    /// TS: "handles multiple metadata suffixes" — src/utils/filename.test.ts
    #[test]
    fn ts_handles_multiple_metadata_suffixes() {
        assert_eq!(
            sanitize_track_filename("Song (Official Music Video) [HD]"),
            "Song"
        );
    }

    /// TS: "preserves normal text" — src/utils/filename.test.ts
    #[test]
    fn ts_preserves_normal_text() {
        assert_eq!(
            sanitize_track_filename("Normal Song Title"),
            "Normal Song Title"
        );
    }

    /// TS: "replaces single quotes (regex character class)" — src/utils/filename.test.ts
    #[test]
    fn ts_replaces_single_quotes_regex_character_class() {
        assert_eq!(sanitize_track_filename("Song's"), "Song's");
    }

    /// TS: "trims whitespace" — src/utils/filename.test.ts
    #[test]
    fn ts_trims_whitespace() {
        assert_eq!(sanitize_track_filename("  Song  "), "Song");
    }

    /// TS: "removes trailing dots" — src/utils/filename.test.ts
    #[test]
    fn ts_removes_trailing_dots() {
        assert_eq!(sanitize_track_filename("Song..."), "Song");
    }

    /// TS: "collapses multiple spaces into one" — src/utils/filename.test.ts
    #[test]
    fn ts_collapses_multiple_spaces_into_one() {
        assert_eq!(sanitize_track_filename("Song   Title"), "Song Title");
    }

    /// TS: "removes all illegal chars: backslash, slash, colon, asterisk, question,
    /// angle brackets, pipe" — src/utils/filename.test.ts
    #[test]
    fn ts_removes_all_illegal_chars_backslash_slash_colon_asterisk_question_angle_brackets_pipe() {
        assert_eq!(sanitize_track_filename(r"a\b/c:d*e?f<g>h|i"), "abcdefghi");
    }

    /// TS: "strips audio metadata suffix" — src/utils/filename.test.ts
    #[test]
    fn ts_strips_audio_metadata_suffix() {
        assert_eq!(sanitize_track_filename("Song (Audio)"), "Song");
        assert_eq!(sanitize_track_filename("Song [Official Audio]"), "Song");
    }

    /// TS: "strips visualizer metadata" — src/utils/filename.test.ts
    #[test]
    fn ts_strips_visualizer_metadata() {
        assert_eq!(sanitize_track_filename("Song (Visualizer)"), "Song");
    }

    /// TS: "strips dash-separated official video suffix" — src/utils/filename.test.ts
    #[test]
    fn ts_strips_dash_separated_official_video_suffix() {
        assert_eq!(sanitize_track_filename("Song - Official Video"), "Song");
        assert_eq!(
            sanitize_track_filename("Song \u{2013} Official Video"),
            "Song"
        );
    }

    /// TS: "handles 4K/8K metadata" — src/utils/filename.test.ts
    #[test]
    fn ts_handles_4k_8k_metadata() {
        assert_eq!(sanitize_track_filename("Song [4K]"), "Song");
        assert_eq!(sanitize_track_filename("Song (8K)"), "Song");
    }

    /// TS: "is case-insensitive when stripping metadata" — src/utils/filename.test.ts
    #[test]
    fn ts_is_case_insensitive_when_stripping_metadata() {
        assert_eq!(sanitize_track_filename("Song (OFFICIAL VIDEO)"), "Song");
        assert_eq!(sanitize_track_filename("Song (official video)"), "Song");
        assert_eq!(sanitize_track_filename("Song - LYRICS"), "Song");
    }

    /// TS: "handles empty string" — src/utils/filename.test.ts
    #[test]
    fn ts_handles_empty_string() {
        assert_eq!(sanitize_track_filename(""), "");
    }

    // ---------------------------------------------------------------------
    // Dedicated quirk tests — specs/03-matching.md Part A rules 1–7
    // ---------------------------------------------------------------------

    /// Spec rule 1: first marker in [" feat.", " ft.", "(feat.", "(ft."]
    /// wins even when a later-listed marker appears earlier in the title.
    #[test]
    fn quirk_feat_marker_priority_follows_feat_strings_order() {
        let (artists_out, title) = extract(&["Artist1"], "Song (ft. Artist2) feat. Artist3");
        assert_eq!(artists_out, artists(&["Artist1", "Artist3"]));
        assert_eq!(title, "Song (ft. Artist2)");

        let (artists_out, title) = extract(&["Artist1"], "Song feat. Artist2 ft. Artist3");
        assert_eq!(artists_out, artists(&["Artist1", "Artist2 ft. Artist3"]));
        assert_eq!(title, "Song");
    }

    /// Spec rule 2: JS split semantics split on all marker occurrences; only
    /// the segment between the first and second occurrence is featured.
    #[test]
    fn quirk_js_split_uses_all_occurrences_and_takes_second_segment() {
        let (artists_out, title) = extract(&["Artist1"], "Song feat. Artist2 feat. Artist3");
        assert_eq!(artists_out, artists(&["Artist1", "Artist2"]));
        assert_eq!(title, "Song");

        let (artists_out, title) = extract(&["Artist1"], "Song (feat. Artist2) (feat. Artist3)");
        assert_eq!(artists_out, artists(&["Artist1", "Artist2"]));
        assert_eq!(title, "Song");
    }

    /// Spec rule 3: empty featured part keeps the original, untrimmed title.
    #[test]
    fn quirk_empty_feat_keeps_original_untrimmed_title() {
        let (artists_out, title) = extract(&["Artist1"], "  Song   feat. ");
        assert_eq!(artists_out, artists(&["Artist1"]));
        assert_eq!(title, "  Song   feat. ");

        let (artists_out, title) = extract(&["Artist1"], "Song (feat. )");
        assert_eq!(artists_out, artists(&["Artist1"]));
        assert_eq!(title, "Song (feat. )");
    }

    /// Spec rule 4: remove `)`, split on comma/ampersand, trim, drop empties,
    /// dedupe case-insensitively preserving order.
    #[test]
    fn quirk_feat_list_split_handles_commas_ampersands_parens_and_empties() {
        let (artists_out, title) = extract(&["Artist1"], "Song (feat. A, B & C)");
        assert_eq!(artists_out, artists(&["Artist1", "A", "B", "C"]));
        assert_eq!(title, "Song");

        let (artists_out, _) = extract(&["Artist1"], "Song feat. A&B,, &  ,C)");
        assert_eq!(artists_out, artists(&["Artist1", "A", "B", "C"]));

        let (artists_out, _) = extract(&["Artist1"], "Song feat. A, a, B");
        assert_eq!(artists_out, artists(&["Artist1", "A", "B"]));
    }

    #[test]
    fn quirk_feat_merge_dedupes_case_insensitively_preserving_order() {
        let (artists_out, title) = extract(
            &["Artist1", "Artist2"],
            "Song feat. artist2, ARTIST1, Artist3",
        );
        assert_eq!(artists_out, artists(&["Artist1", "Artist2", "Artist3"]));
        assert_eq!(title, "Song");
    }

    /// Spec rule 5: illegal-character stripping happens before metadata
    /// stripping, so removing a colon/asterisk can expose a metadata keyword.
    #[test]
    fn quirk_sanitizer_order_illegal_chars_before_metadata() {
        assert_eq!(sanitize_track_filename("Song (Off:icial Video)"), "Song");
        assert_eq!(sanitize_track_filename("Song [Off*icial Audio]"), "Song");
        assert_eq!(sanitize_track_filename("R&B (Official Video)"), "RandB");
    }

    /// Spec rule 5: trailing-dot stripping is last, after metadata stripping,
    /// whitespace collapsing, and trimming.
    #[test]
    fn quirk_sanitizer_order_trailing_dots_last() {
        assert_eq!(sanitize_track_filename("Song... (Official Video)"), "Song");
        assert_eq!(sanitize_track_filename("  Song...  "), "Song");
        assert_eq!(sanitize_track_filename("..."), "");
    }

    /// Spec rule 5: TS's curly-quote replace is an ASCII-apostrophe no-op and
    /// is intentionally skipped; apostrophes pass through unchanged.
    #[test]
    fn quirk_sanitizer_preserves_apostrophes_and_skips_noop_quote_replace() {
        assert_eq!(sanitize_track_filename("Song's"), "Song's");
        assert_eq!(sanitize_track_filename("Song''s"), "Song''s");
        assert_eq!(sanitize_track_filename("Song\u{2019}s"), "Song\u{2019}s");
    }

    /// Spec rule 6: every metadata keyword is stripped in bracket/paren form
    /// (all occurrences, case-insensitive, either delimiter pairing, with any
    /// non-`)]` tail).
    #[test]
    fn quirk_sanitizer_strips_all_bracket_metadata_keywords() {
        const KEYWORDS: [&str; 13] = [
            "official",
            "audio",
            "video",
            "lyrics",
            "lyric",
            "visualizer",
            "mv",
            "music video",
            "official music video",
            "official video",
            "hd",
            "4k",
            "8k",
        ];
        for keyword in KEYWORDS {
            for (open, close) in [("(", ")"), ("[", "]")] {
                assert_eq!(
                    sanitize_track_filename(&format!("Song {open}{keyword}{close}")),
                    "Song",
                    "bracket keyword {keyword}"
                );
                assert_eq!(
                    sanitize_track_filename(&format!(
                        "Song {open}{}{close}",
                        keyword.to_uppercase()
                    )),
                    "Song",
                    "uppercase bracket keyword {keyword}"
                );
            }
            assert_eq!(
                sanitize_track_filename(&format!("Song ({}]", keyword)),
                "Song",
                "mismatched delimiters for {keyword}"
            );
        }

        assert_eq!(
            sanitize_track_filename("Song (Official Video 2024 remaster)"),
            "Song"
        );
        assert_eq!(
            sanitize_track_filename("Song (Official) (Audio) [HD]"),
            "Song"
        );
        assert_eq!(
            sanitize_track_filename("Song (Live Official Video)"),
            "Song (Live Official Video)"
        );
        assert_eq!(
            sanitize_track_filename("Song (Official Video"),
            "Song (Official Video"
        );
    }

    /// Spec rule 6: every keyword is stripped in dash-suffix form with `-`,
    /// en dash (U+2013), and em dash (U+2014), consumes to end of string, and
    /// requires an ASCII word boundary after the keyword.
    #[test]
    fn quirk_sanitizer_strips_all_dash_metadata_keywords_and_unicode_dashes() {
        const KEYWORDS: [&str; 13] = [
            "official",
            "audio",
            "video",
            "lyrics",
            "lyric",
            "visualizer",
            "mv",
            "music video",
            "official music video",
            "official video",
            "hd",
            "4k",
            "8k",
        ];
        for keyword in KEYWORDS {
            for dash in ['-', '\u{2013}', '\u{2014}'] {
                assert_eq!(
                    sanitize_track_filename(&format!("Song {dash} {keyword}")),
                    "Song",
                    "dash U+{:04X} keyword {keyword}",
                    dash as u32
                );
                assert_eq!(
                    sanitize_track_filename(&format!("Song {dash} {}", keyword.to_uppercase())),
                    "Song",
                    "uppercase dash U+{:04X} keyword {keyword}",
                    dash as u32
                );
            }
        }

        // Consumes to end; non-keyword dashes survive; suffix must start a word.
        assert_eq!(
            sanitize_track_filename("Song - Audio remix version"),
            "Song"
        );
        assert_eq!(sanitize_track_filename("Song-Lyrics"), "Song");
        assert_eq!(sanitize_track_filename("Song - HD!"), "Song");
        assert_eq!(
            sanitize_track_filename("Part 1 - Live - Lyrics"),
            "Part 1 - Live"
        );
        assert_eq!(sanitize_track_filename("Song - Live"), "Song - Live");
        assert_eq!(sanitize_track_filename("Song - LyricsX"), "Song - LyricsX");
        // JS `\b` is ASCII: `é` is a non-word character, so the boundary holds.
        assert_eq!(sanitize_track_filename("Song - Audio\u{00E9}"), "Song");
    }

    /// Spec rule 5: whitespace handling follows ECMAScript's set (includes
    /// U+FEFF, excludes U+0085) and collapses runs to one space before trim.
    #[test]
    fn quirk_sanitizer_uses_js_whitespace_set() {
        assert_eq!(sanitize_track_filename("Song\t\n \nTitle"), "Song Title");
        assert_eq!(sanitize_track_filename("\u{FEFF}Song\u{FEFF}"), "Song");
        assert_eq!(
            sanitize_track_filename("Song\u{0085}Title"),
            "Song\u{0085}Title"
        );
        assert_eq!(
            sanitize_track_filename("Song\u{00A0}\u{00A0}Title"),
            "Song Title"
        );
    }

    // ---------------------------------------------------------------------
    // build_mp3_filename — spec rule 7 / parity P3
    // ---------------------------------------------------------------------

    #[test]
    fn build_mp3_filename_with_artists() {
        assert_eq!(
            build("Song", "Artist1", &["Artist1", "Artist2"], Some(true)),
            "Artist1, Artist2 - Song.mp3"
        );
    }

    #[test]
    fn build_mp3_filename_without_artist_prefix() {
        assert_eq!(
            build("Song", "Artist1", &["Artist1", "Artist2"], Some(false)),
            "Song.mp3"
        );
        assert_eq!(
            build("Song feat. Guest", "Artist1", &["Artist1"], Some(false)),
            "Song.mp3"
        );
    }

    #[test]
    fn build_mp3_filename_defaults_to_including_artists() {
        assert_eq!(
            build("Song", "Artist1", &["Artist1"], None),
            "Artist1 - Song.mp3"
        );
    }

    #[test]
    fn build_mp3_filename_falls_back_to_single_artist() {
        assert_eq!(
            build("Song", "Solo Artist", &[], Some(true)),
            "Solo Artist - Song.mp3"
        );
        assert_eq!(
            build("Song feat. Guest", "Solo Artist", &[], Some(true)),
            "Solo Artist, Guest - Song.mp3"
        );
    }

    #[test]
    fn build_mp3_filename_strips_metadata_through_full_builder() {
        assert_eq!(
            build(
                "Song (Official Video)",
                "Artist & Co",
                &["Artist & Co"],
                Some(true)
            ),
            "Artist and Co - Song.mp3"
        );
        assert_eq!(
            build("Song - Lyrics", "Artist1", &["Artist1"], Some(true)),
            "Artist1 - Song.mp3"
        );
    }

    #[test]
    fn build_mp3_filename_extracts_featured_artists() {
        assert_eq!(
            build("Song feat. Artist2", "Artist1", &["Artist1"], Some(true)),
            "Artist1, Artist2 - Song.mp3"
        );
        assert_eq!(
            build(
                "Song (feat. Guest)",
                "Artist1",
                &["Artist1", "Guest"],
                Some(true)
            ),
            "Artist1, Guest - Song.mp3"
        );
    }

    #[test]
    fn build_mp3_filename_drops_empty_sanitized_artists() {
        assert_eq!(
            build("Song", "???", &["???", "\\/:*"], Some(true)),
            "Song.mp3"
        );
        assert_eq!(
            build("Song", "Artist1", &["???", "Artist1"], Some(true)),
            "Artist1 - Song.mp3"
        );
    }
}
