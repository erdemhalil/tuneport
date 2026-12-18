//! YouTube client wrapper around the `yt-dlp` crate (spec `02-youtube.md`).
//!
//! The rest of the system only sees three operations: [`Youtube::search`],
//! [`Youtube::resolve`], and [`Youtube::download_mp3`]. The extractor and
//! binary installation mechanics stay behind this wrapper.

use std::path::PathBuf;

use yt_dlp::Downloader;
use yt_dlp::model::playlist::PlaylistEntry;
use yt_dlp::model::selector::AudioQuality;

use crate::error::{Error, Result};

/// Full video metadata returned by [`Youtube::resolve`] and accepted by
/// [`Youtube::download_mp3`].
///
/// Re-exported from the `yt-dlp` crate so callers never need to depend on
/// `yt-dlp` directly to name the type or reach its public fields.
pub use yt_dlp::model::Video;

/// One available YouTube search result, in relevance order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    /// The 11-character YouTube video id.
    pub video_id: String,
    /// The video title.
    pub title: String,
    /// The channel/uploader display name, when reported.
    pub channel: Option<String>,
    /// The video duration in whole seconds, when reported.
    pub duration_secs: Option<u64>,
    /// A thumbnail URL, when reported.
    pub thumbnail: Option<String>,
    /// The video URL reported by the extractor.
    pub url: String,
}

const WATCH_URL_PREFIX: &str = "https://www.youtube.com/watch?v=";
const VIDEO_ID_LEN: usize = 11;

/// YouTube client: search, resolve metadata, and download audio as MP3.
pub struct Youtube {
    downloader: Downloader,
}

impl Youtube {
    /// Creates a client that auto-installs `yt-dlp` and `ffmpeg` into
    /// `binaries_dir` on first use and reuses existing binaries afterwards.
    ///
    /// `output_dir` is the default download root created for the underlying
    /// client; the queue always passes explicit destination paths to
    /// [`Youtube::download_mp3`].
    pub async fn with_auto_binaries(
        binaries_dir: impl Into<PathBuf>,
        output_dir: impl Into<PathBuf>,
    ) -> Result<Self> {
        let binaries_dir = binaries_dir.into();
        let output_dir = output_dir.into();
        tracing::debug!(
            binaries_dir = ?binaries_dir,
            output_dir = ?output_dir,
            "initializing YouTube client with auto-installed binaries"
        );

        let downloader = Downloader::with_new_binaries(binaries_dir.clone(), output_dir)
            .await
            .map_err(|source| Error::youtube_setup(binaries_dir.clone(), source))?
            .build()
            .await
            .map_err(|source| Error::youtube_setup(binaries_dir, source))?;

        Ok(Self { downloader })
    }

    /// Searches YouTube and returns up to `limit` available results in
    /// relevance order.
    ///
    /// Empty or whitespace-only queries (and `limit == 0`) return an empty
    /// vector without touching the network. Unavailable entries (private,
    /// deleted, and similar) are filtered using the playlist entry
    /// availability field.
    pub async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>> {
        if query.trim().is_empty() || limit == 0 {
            tracing::debug!(
                limit,
                "skipping YouTube search for blank query or zero limit"
            );
            return Ok(Vec::new());
        }

        tracing::debug!(query, limit, "searching YouTube");
        let playlist = self
            .downloader
            .youtube_extractor()
            .search(query, limit)
            .await
            .map_err(|source| Error::youtube_search(query, source))?;

        let results: Vec<SearchResult> = playlist
            .entries
            .iter()
            .filter_map(search_result_from_entry)
            .take(limit)
            .collect();

        tracing::debug!(
            query,
            result_count = results.len(),
            "YouTube search completed"
        );
        Ok(results)
    }

    /// Resolves a bare 11-character video id or an absolute http(s) URL to
    /// full video metadata.
    ///
    /// Bare ids are canonicalized to
    /// `https://www.youtube.com/watch?v=<id>`; absolute URLs pass through
    /// unchanged. Anything else returns [`Error::InvalidVideoRef`].
    pub async fn resolve(&self, id_or_url: &str) -> Result<Video> {
        let canonical = canonical_video_ref(id_or_url)?;

        tracing::debug!(video_ref = %canonical, "resolving YouTube video");
        let video = self
            .downloader
            .fetch_video_infos(&canonical)
            .await
            .map_err(|source| Error::youtube_resolve(&canonical, source))?;

        tracing::debug!(video_id = %video.id, title = %video.title, "resolved YouTube video");
        Ok(video)
    }

    /// Downloads the video's audio stream as an MP3 at `dest` (honored as a
    /// full path, never joined under the configured output directory),
    /// embedding the video thumbnail as cover art.
    ///
    /// Progress is forwarded from the underlying crate as a `0.0..=1.0`
    /// fraction; the wrapper never fabricates updates. Because the crate runs
    /// the callback on its download worker, `progress` must be
    /// `Send + Sync + 'static`. Returns the path of the written file.
    pub async fn download_mp3<F>(
        &self,
        video: &Video,
        dest: impl Into<PathBuf>,
        progress: F,
    ) -> Result<PathBuf>
    where
        F: Fn(f64) + Send + Sync + 'static,
    {
        let dest = absolute_destination(dest.into())?;

        tracing::info!(video_id = %video.id, dest = ?dest, "downloading YouTube audio as MP3");
        let path = self
            .downloader
            .download(video, dest)
            .audio_only()
            .audio_quality(AudioQuality::Best)
            .embed_thumbnail(true)
            .with_progress(progress)
            .execute()
            .await
            .map_err(|source| Error::youtube_download(&video.id, source))?;
        tracing::info!(video_id = %video.id, path = ?path, "downloaded YouTube audio as MP3");

        Ok(path)
    }
}

/// Canonicalizes a bare video id or validates an absolute http(s) URL.
fn canonical_video_ref(id_or_url: &str) -> Result<String> {
    let rejected = |reason: &'static str| Error::InvalidVideoRef {
        reference: id_or_url.to_owned(),
        reason,
    };

    if id_or_url.trim().is_empty() {
        return Err(rejected("reference is empty"));
    }

    if let Some((scheme, rest)) = id_or_url.split_once("://") {
        if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
            return Err(rejected("only absolute http(s) URLs are supported"));
        }
        if rest.is_empty() {
            return Err(rejected("URL is missing a host"));
        }
        return Ok(id_or_url.to_owned());
    }

    if id_or_url.len() == VIDEO_ID_LEN
        && id_or_url
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Ok(format!("{WATCH_URL_PREFIX}{id_or_url}"));
    }

    if id_or_url.chars().count() == VIDEO_ID_LEN {
        return Err(rejected(
            "video id must contain only ASCII letters, digits, '-' or '_'",
        ));
    }

    Err(rejected(
        "expected an absolute http(s) URL or an 11-character video id",
    ))
}

/// Resolves a destination path exactly as supplied, anchored to the current
/// directory when relative so it is never joined under the client's default
/// output directory by the crate.
fn absolute_destination(dest: PathBuf) -> Result<PathBuf> {
    if dest.is_absolute() {
        return Ok(dest);
    }
    let cwd = std::env::current_dir().map_err(|source| Error::Io {
        path: dest.clone(),
        source,
    })?;
    Ok(cwd.join(dest))
}

/// Maps one flat playlist/search entry into a [`SearchResult`], dropping
/// unavailable (private, deleted, ...) entries.
fn search_result_from_entry(entry: &PlaylistEntry) -> Option<SearchResult> {
    if !entry.is_available() {
        return None;
    }

    Some(SearchResult {
        video_id: entry.id.clone(),
        title: entry.title.clone(),
        channel: entry.uploader.clone(),
        duration_secs: entry
            .duration
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
            .map(|seconds| seconds.round() as u64),
        thumbnail: entry.thumbnail.clone(),
        url: entry.url.clone(),
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use yt_dlp::Downloader;
    use yt_dlp::client::deps::Libraries;

    use super::*;

    async fn offline_client() -> Youtube {
        let libraries = Libraries::new(
            PathBuf::from("missing-yt-dlp-binary"),
            PathBuf::from("missing-ffmpeg-binary"),
        );
        let downloader = Downloader::builder(libraries, std::env::temp_dir())
            .build()
            .await
            .expect("building a downloader must not touch the network or binaries");
        Youtube { downloader }
    }

    fn invalid_reason(input: &str) -> &'static str {
        match canonical_video_ref(input) {
            Err(Error::InvalidVideoRef { reference, reason }) => {
                assert_eq!(reference, input);
                reason
            }
            other => panic!("expected InvalidVideoRef for {input:?}, got {other:?}"),
        }
    }

    #[test]
    fn bare_video_id_canonicalizes_to_watch_url() {
        assert_eq!(
            canonical_video_ref("jNQXAC9IVRw").expect("bare id canonicalizes"),
            "https://www.youtube.com/watch?v=jNQXAC9IVRw"
        );
        assert_eq!(
            canonical_video_ref("aB_-1234567").expect("id with - and _ canonicalizes"),
            "https://www.youtube.com/watch?v=aB_-1234567"
        );
    }

    #[test]
    fn absolute_http_and_https_urls_pass_through_unchanged() {
        let https = "https://www.youtube.com/watch?v=jNQXAC9IVRw&list=PL123&t=42s";
        assert_eq!(
            canonical_video_ref(https).expect("https URL passes through"),
            https
        );

        let http = "http://example.com/video.mp4?x=1";
        assert_eq!(
            canonical_video_ref(http).expect("http URL passes through"),
            http
        );

        let uppercase = "HTTPS://www.youtube.com/watch?v=jNQXAC9IVRw";
        assert_eq!(
            canonical_video_ref(uppercase).expect("uppercase scheme passes through"),
            uppercase
        );
    }

    #[test]
    fn empty_or_whitespace_reference_is_invalid() {
        assert_eq!(invalid_reason(""), "reference is empty");
        assert_eq!(invalid_reason("   \t\n"), "reference is empty");
    }

    #[test]
    fn garbage_reference_is_invalid() {
        assert_eq!(
            invalid_reason("not a video reference"),
            "expected an absolute http(s) URL or an 11-character video id"
        );
    }

    #[test]
    fn wrong_length_bare_id_is_invalid() {
        assert_eq!(
            invalid_reason("jNQXAC9IVR"),
            "expected an absolute http(s) URL or an 11-character video id"
        );
        assert_eq!(
            invalid_reason("jNQXAC9IVRwX"),
            "expected an absolute http(s) URL or an 11-character video id"
        );
    }

    #[test]
    fn eleven_char_reference_with_invalid_chars_is_invalid() {
        assert_eq!(
            invalid_reason("jNQXAC9IVR!"),
            "video id must contain only ASCII letters, digits, '-' or '_'"
        );
    }

    #[test]
    fn non_http_scheme_is_invalid() {
        assert_eq!(
            invalid_reason("ftp://example.com/video"),
            "only absolute http(s) URLs are supported"
        );
        assert_eq!(
            invalid_reason("file:///C:/video.mp4"),
            "only absolute http(s) URLs are supported"
        );
        assert_eq!(invalid_reason("https://"), "URL is missing a host");
    }

    #[tokio::test]
    async fn resolve_rejects_invalid_reference_without_touching_network() {
        let youtube = offline_client().await;

        let err = youtube
            .resolve("not-a-valid-ref")
            .await
            .expect_err("invalid reference must be rejected");

        assert!(matches!(err, Error::InvalidVideoRef { .. }));
        assert!(err.to_string().contains("not-a-valid-ref"));
    }

    #[tokio::test]
    async fn blank_query_search_short_circuits_without_network() {
        let youtube = offline_client().await;

        let empty = youtube
            .search("", 10)
            .await
            .expect("blank query must short-circuit");
        assert!(empty.is_empty());

        let whitespace = youtube
            .search("  \t\n ", 10)
            .await
            .expect("whitespace query must short-circuit");
        assert!(whitespace.is_empty());

        let zero_limit = youtube
            .search("Me at the zoo", 0)
            .await
            .expect("zero limit must short-circuit");
        assert!(zero_limit.is_empty());
    }

    fn entry(id: &str, availability: Option<&str>, duration: Option<f64>) -> PlaylistEntry {
        PlaylistEntry {
            id: id.to_owned(),
            title: format!("Title {id}"),
            url: format!("https://www.youtube.com/watch?v={id}"),
            index: None,
            duration,
            thumbnail: None,
            uploader: Some("Channel".to_owned()),
            channel_id: None,
            availability: availability.map(str::to_owned),
        }
    }

    #[test]
    fn search_result_mapping_filters_unavailable_and_maps_fields() {
        let public = entry("jNQXAC9IVRw", Some("public"), Some(18.0));
        let unlisted = entry("unlistedId1", Some("unlisted"), Some(42.6));
        let missing_availability = entry("noAvailId12", None, Some(5.0));
        let private = entry("privateId12", Some("private"), Some(10.0));
        let unavailable = entry("deletedId12", Some("needs_auth"), None);

        assert!(search_result_from_entry(&private).is_none());
        assert!(search_result_from_entry(&unavailable).is_none());

        let mapped = search_result_from_entry(&public).expect("public entry maps");
        assert_eq!(
            mapped,
            SearchResult {
                video_id: "jNQXAC9IVRw".to_owned(),
                title: "Title jNQXAC9IVRw".to_owned(),
                channel: Some("Channel".to_owned()),
                duration_secs: Some(18),
                thumbnail: None,
                url: "https://www.youtube.com/watch?v=jNQXAC9IVRw".to_owned(),
            }
        );
        assert_eq!(
            search_result_from_entry(&unlisted).map(|result| result.duration_secs),
            Some(Some(43))
        );
        assert!(search_result_from_entry(&missing_availability).is_some());
    }

    #[test]
    fn relative_destination_is_anchored_to_current_dir() {
        let cwd = std::env::current_dir().expect("current dir");
        assert_eq!(
            absolute_destination(PathBuf::from("downloads/song.mp3")).expect("relative dest"),
            cwd.join("downloads/song.mp3")
        );

        let absolute = std::env::temp_dir().join("tuneport-absolute-dest-test.mp3");
        assert_eq!(
            absolute_destination(absolute.clone()).expect("absolute dest"),
            absolute
        );
    }
}
