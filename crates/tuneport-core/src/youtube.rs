//! YouTube client wrapper around the `yt-dlp` crate (spec `02-youtube.md`).
//!
//! The rest of the system only sees three operations: [`Youtube::search`],
//! [`Youtube::resolve`], and [`Youtube::download_mp3`]. The extractor and
//! binary installation mechanics stay behind this wrapper.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use yt_dlp::metadata::MetadataManager;
use yt_dlp::model::format::FormatType;
use yt_dlp::model::playlist::PlaylistEntry;
use yt_dlp::model::selector::{AudioCodecPreference, AudioQuality, ThumbnailQuality};
use yt_dlp::utils::fs::create_temp_file;
use yt_dlp::{Downloader, VideoSelection, download};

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
/// Target MP3 audio bitrate: LAME's maximum, required by the owner decision
/// recorded in `specs/02-youtube.md` (2026-12-19).
const MP3_AUDIO_BITRATE: &str = "320k";

/// Status of the managed `yt-dlp` and `ffmpeg` binaries behind
/// [`Youtube::binary_status`] (`specs/01-architecture.md`, `specs/07-ui.md`
/// Settings).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinaryStatus {
    /// The directory that should hold the managed binaries.
    pub binaries_dir: PathBuf,
    /// Whether the OS-specific `yt-dlp` executable exists in `binaries_dir`.
    pub yt_dlp_present: bool,
    /// Whether the OS-specific `ffmpeg` executable exists in `binaries_dir`.
    pub ffmpeg_present: bool,
}

/// YouTube client: search, resolve metadata, and download audio as MP3.
pub struct Youtube {
    downloader: Downloader,
    binaries_dir: PathBuf,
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
            .map_err(|source| Error::youtube_setup(binaries_dir.clone(), source))?;

        Ok(Self {
            downloader,
            binaries_dir,
        })
    }

    /// Reports whether the managed `yt-dlp` and `ffmpeg` executables exist in
    /// the configured binaries directory, without touching the network or
    /// shelling out to PATH-installed tools.
    pub fn binary_status(&self) -> BinaryStatus {
        let yt_dlp = self.binaries_dir.join(executable_name("yt-dlp"));
        let ffmpeg = self.binaries_dir.join(executable_name("ffmpeg"));
        BinaryStatus {
            binaries_dir: self.binaries_dir.clone(),
            yt_dlp_present: yt_dlp.is_file(),
            ffmpeg_present: ffmpeg.is_file(),
        }
    }

    /// Updates the managed `yt-dlp` binary through the `yt-dlp` crate's
    /// `Downloader::update_downloader()` passthrough (`yt-dlp --update`),
    /// which uses the binary inside `binaries_dir` and never shells out to a
    /// PATH-installed `yt-dlp`. `ffmpeg` stays managed by the crate's
    /// auto-install. Errors are wrapped in [`Error::YoutubeUpdate`] with
    /// URLs redacted.
    pub async fn update_binaries(&self) -> Result<()> {
        tracing::info!(
            binaries_dir = ?self.binaries_dir,
            "updating managed yt-dlp binary"
        );
        self.downloader
            .update_downloader()
            .await
            .map_err(|source| Error::youtube_update(self.binaries_dir.clone(), source))?;
        Ok(())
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

    /// Downloads the video's best audio stream and encodes it as a 320 kbps
    /// (LAME max) MP3 at `dest` (honored as a full path, never joined under
    /// the configured output directory), preserving video metadata and
    /// embedding the video thumbnail as cover art.
    ///
    /// Progress is forwarded from the underlying crate's download step as a
    /// `0.0..=1.0` fraction; the wrapper never fabricates updates (the
    /// transcode and thumbnail-embedding steps do not report progress).
    /// Because the crate runs the callback on its download worker, `progress`
    /// must be `Send + Sync + 'static`. Returns the path of the written file.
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

        // The fluent `.mp3` path in the crate hardcodes `-b:a 192k`. Select the
        // same best-audio source format the crate would pick, download it to a
        // unique temp file with that source extension so the crate copies it
        // unchanged (no intermediate lossy MP3 pass), then transcode once to
        // 320 kbps MP3 via the crate's public FFmpeg post-processing API.
        let source_format = video
            .select_audio_format(AudioQuality::Best, AudioCodecPreference::Any)
            .ok_or_else(|| {
                Error::youtube_download(
                    &video.id,
                    yt_dlp::error::Error::FormatNotAvailable {
                        video_id: video.id.clone(),
                        format_type: FormatType::Audio,
                        available_formats: video
                            .formats
                            .iter()
                            .map(|format| format.format_id.clone())
                            .collect(),
                    },
                )
            })?;
        let source_ext = source_format.download_info.ext.as_str();

        tracing::info!(
            video_id = %video.id,
            dest = ?dest,
            source_ext,
            "downloading YouTube audio as 320 kbps MP3"
        );

        let raw_guard = create_temp_file("tuneport_source", source_ext);
        let raw_path = raw_guard.path().to_path_buf();

        self.downloader
            .download(video, raw_path.clone())
            .audio_only()
            .audio_quality(AudioQuality::Best)
            .embed_thumbnail(false)
            .with_progress(progress)
            .execute()
            .await
            .map_err(|source| Error::youtube_download(&video.id, source))?;

        yt_dlp::utils::create_parent_dir(&dest)
            .await
            .map_err(|source| Error::youtube_download(&video.id, source))?;
        remove_existing_destination(&dest)
            .await
            .map_err(|source| Error::youtube_download(&video.id, source))?;

        self.downloader
            .postprocess_audio_to_path(&raw_path, &dest, mp3_postprocess_config())
            .await
            .map_err(|source| Error::youtube_download(&video.id, source))?;

        let metadata_manager =
            MetadataManager::with_ffmpeg_path(&self.downloader.libraries().ffmpeg);
        if let Err(error) = metadata_manager.add_metadata(&dest, video).await {
            tracing::warn!(
                video_id = %video.id,
                dest = ?dest,
                error = %crate::error::redact_source(&error),
                "failed to add metadata to MP3; keeping downloaded audio"
            );
        }

        self.embed_thumbnail_best_effort(video, &dest).await;

        tracing::info!(
            video_id = %video.id,
            path = ?dest,
            "downloaded YouTube audio as 320 kbps MP3"
        );

        Ok(dest)
    }

    /// Downloads and embeds the best thumbnail as cover art using the crate's
    /// public APIs. Best effort: failure logs a warning and keeps the MP3,
    /// matching the crate's own `maybe_embed_thumbnail` behavior.
    async fn embed_thumbnail_best_effort(&self, video: &Video, dest: &Path) {
        let Some(thumbnail) = video.select_thumbnail(ThumbnailQuality::Best) else {
            tracing::warn!(
                video_id = %video.id,
                dest = ?dest,
                "no thumbnail available to embed into MP3"
            );
            return;
        };
        let thumb_guard = create_temp_file("tuneport_thumb", thumbnail_extension(&thumbnail.url));

        match self
            .downloader
            .download_thumbnail(video, ThumbnailQuality::Best, thumb_guard.path())
            .await
        {
            Ok(_) => {
                if let Err(error) = self
                    .downloader
                    .embed_thumbnail_file(dest, thumb_guard.path())
                    .await
                {
                    tracing::warn!(
                        video_id = %video.id,
                        dest = ?dest,
                        error = %crate::error::redact_source(&error),
                        "failed to embed thumbnail into MP3"
                    );
                }
            }
            Err(error) => {
                tracing::warn!(
                    video_id = %video.id,
                    dest = ?dest,
                    error = %crate::error::redact_source(&error),
                    "failed to download thumbnail for MP3 embedding"
                );
            }
        }
    }
}

/// Platform-specific executable file name matching the `yt-dlp` crate's
/// managed binary naming (`.exe` on Windows, plain name elsewhere).
fn executable_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_owned()
    }
}

/// Builds the FFmpeg post-processing config for 320 kbps MP3.
fn mp3_postprocess_config() -> download::PostProcessConfig {
    download::PostProcessConfig::new()
        .with_audio_codec(download::AudioCodec::MP3)
        .with_audio_bitrate(MP3_AUDIO_BITRATE)
}

/// Removes a pre-existing destination before post-processing. The crate's
/// post-processing command does not pass `-y`, so an existing file would make
/// FFmpeg fail (the previous fluent MP3 path passed `-y` and overwrote it).
async fn remove_existing_destination(path: &Path) -> std::result::Result<(), yt_dlp::error::Error> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(yt_dlp::error::Error::io_with_path(
            "removing existing MP3 destination",
            path,
            error,
        )),
    }
}

/// Picks a safe file extension for a thumbnail URL, falling back to `jpg`.
fn thumbnail_extension(url: &str) -> &str {
    url.split('?')
        .next()
        .and_then(|path| path.rsplit('/').next())
        .and_then(|name| name.rsplit_once('.').map(|(_, ext)| ext))
        .filter(|ext| {
            !ext.is_empty()
                && ext.len() <= 5
                && ext.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .unwrap_or("jpg")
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
        offline_client_with_binaries(PathBuf::from("missing-binaries")).await
    }

    async fn offline_client_with_binaries(binaries_dir: PathBuf) -> Youtube {
        let libraries = Libraries::new(
            PathBuf::from("missing-yt-dlp-binary"),
            PathBuf::from("missing-ffmpeg-binary"),
        );
        let downloader = Downloader::builder(libraries, std::env::temp_dir())
            .build()
            .await
            .expect("building a downloader must not touch the network or binaries");
        Youtube {
            downloader,
            binaries_dir,
        }
    }

    #[test]
    fn executable_name_is_platform_specific() {
        if cfg!(windows) {
            assert_eq!(executable_name("yt-dlp"), "yt-dlp.exe");
            assert_eq!(executable_name("ffmpeg"), "ffmpeg.exe");
        } else {
            assert_eq!(executable_name("yt-dlp"), "yt-dlp");
            assert_eq!(executable_name("ffmpeg"), "ffmpeg");
        }
    }

    #[tokio::test]
    async fn binary_status_reports_present_and_missing_managed_binaries() {
        let dir = tempfile::tempdir().expect("temp dir");
        let youtube = offline_client_with_binaries(dir.path().to_path_buf()).await;

        let empty = youtube.binary_status();
        assert_eq!(
            empty,
            BinaryStatus {
                binaries_dir: dir.path().to_path_buf(),
                yt_dlp_present: false,
                ffmpeg_present: false,
            }
        );

        let yt_dlp_path = dir.path().join(executable_name("yt-dlp"));
        std::fs::write(&yt_dlp_path, b"fake yt-dlp").expect("write fake yt-dlp");
        let partial = youtube.binary_status();
        assert!(partial.yt_dlp_present);
        assert!(!partial.ffmpeg_present);

        let ffmpeg_path = dir.path().join(executable_name("ffmpeg"));
        std::fs::write(&ffmpeg_path, b"fake ffmpeg").expect("write fake ffmpeg");
        let complete = youtube.binary_status();
        assert!(complete.yt_dlp_present);
        assert!(complete.ffmpeg_present);
        assert_eq!(complete.binaries_dir, dir.path());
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

    #[test]
    fn mp3_postprocess_config_encodes_lame_mp3_at_320k() {
        let config = mp3_postprocess_config();

        assert_eq!(MP3_AUDIO_BITRATE, "320k");
        assert_eq!(config.audio_codec, Some(download::AudioCodec::MP3));
        assert_eq!(config.audio_bitrate.as_deref(), Some("320k"));
        assert!(!config.is_empty());
    }

    #[test]
    fn thumbnail_extension_extracts_safe_suffix_or_defaults_to_jpg() {
        assert_eq!(
            thumbnail_extension("https://i.ytimg.com/vi/jNQXAC9IVRw/maxresdefault.jpg?sqp=abc"),
            "jpg"
        );
        assert_eq!(
            thumbnail_extension("https://i.ytimg.com/vi/jNQXAC9IVRw/hqdefault.png"),
            "png"
        );
        assert_eq!(
            thumbnail_extension("https://i.ytimg.com/vi/jNQXAC9IVRw/hqdefault.webp"),
            "webp"
        );
        assert_eq!(
            thumbnail_extension("https://i.ytimg.com/vi/jNQXAC9IVRw/no-extension"),
            "jpg"
        );
        assert_eq!(
            thumbnail_extension("https://i.ytimg.com/vi/jNQXAC9IVRw/bad.ext/../x"),
            "jpg"
        );
        assert_eq!(thumbnail_extension(""), "jpg");
    }

    #[tokio::test]
    async fn remove_existing_destination_removes_file_and_ignores_missing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("song.mp3");
        std::fs::write(&path, b"stale").expect("write stale destination");

        remove_existing_destination(&path)
            .await
            .expect("removing existing destination succeeds");
        assert!(!path.exists());

        remove_existing_destination(&path)
            .await
            .expect("missing destination is not an error");
    }
}
