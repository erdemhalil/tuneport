//! Real-network integration tests for the `tuneport_core::youtube` wrapper.
//!
//! Every test is ignored so normal `cargo test` never touches the network.
//! Run before milestone sign-off with:
//!
//! ```text
//! cargo test -p tuneport-core --test youtube_network -- --ignored --test-threads=1
//! ```
//!
//! Binaries auto-install into the workspace `./libs` directory and are reused
//! on later runs; downloaded files go to temporary directories and are cleaned
//! up when the tests finish.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::SystemTime;

use tokio::sync::OnceCell;
use tuneport_core::youtube::Youtube;

const ZOO_VIDEO_ID: &str = "jNQXAC9IVRw";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crate lives in <workspace>/crates/tuneport-core")
        .to_path_buf()
}

fn libs_dir() -> PathBuf {
    workspace_root().join("libs")
}

fn downloads_dir() -> PathBuf {
    workspace_root().join("downloads")
}

fn binary_path(name: &str) -> PathBuf {
    let dir = libs_dir();
    if cfg!(windows) {
        dir.join(format!("{name}.exe"))
    } else {
        dir.join(name)
    }
}

/// One shared client so parallel test threads never race the first binary
/// auto-install into `./libs`.
static CLIENT: OnceCell<Youtube> = OnceCell::const_new();

async fn client() -> &'static Youtube {
    CLIENT
        .get_or_init(|| async {
            Youtube::with_auto_binaries(libs_dir(), downloads_dir())
                .await
                .expect("failed to initialize YouTube client with auto-installed binaries")
        })
        .await
}

fn modified_time(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .unwrap_or_else(|error| panic!("failed to stat {}: {error}", path.display()))
        .modified()
        .unwrap_or_else(|error| panic!("failed to read mtime of {}: {error}", path.display()))
}

/// Returns whether an ID3v2 tag at the start of `bytes` contains an APIC
/// (embedded picture) frame. Used only as a printed diagnostic for charter P8.
fn has_id3_apic_frame(bytes: &[u8]) -> bool {
    if bytes.len() < 10 || &bytes[..3] != b"ID3" {
        return false;
    }
    let tag_size = ((usize::from(bytes[6]) & 0x7f) << 21)
        | ((usize::from(bytes[7]) & 0x7f) << 14)
        | ((usize::from(bytes[8]) & 0x7f) << 7)
        | (usize::from(bytes[9]) & 0x7f);
    let end = (10 + tag_size).min(bytes.len());
    bytes[..end].windows(4).any(|window| window == b"APIC")
}

#[tokio::test]
#[ignore = "real network: searches YouTube and auto-installs yt-dlp and ffmpeg"]
async fn search_me_at_the_zoo_returns_available_results_with_durations() {
    const LIMIT: usize = 5;

    let results = client()
        .await
        .search("Me at the zoo", LIMIT)
        .await
        .expect("search failed");

    assert!(
        !results.is_empty(),
        "expected at least one available result"
    );
    assert!(results.len() <= LIMIT);
    for result in &results {
        assert_eq!(
            result.video_id.len(),
            11,
            "unexpected video id {:?}",
            result.video_id
        );
        assert!(
            !result.title.is_empty(),
            "missing title for {}",
            result.video_id
        );
        assert!(
            result.url.starts_with("http"),
            "missing url for {}",
            result.video_id
        );
        assert!(
            result.duration_secs.is_some(),
            "missing duration for {}: {result:?}",
            result.video_id
        );
    }

    println!("{:?}", results);
}

#[tokio::test]
#[ignore = "real network: resolves video metadata through yt-dlp"]
async fn resolve_bare_id_returns_video() {
    let video = client()
        .await
        .resolve(ZOO_VIDEO_ID)
        .await
        .expect("resolve failed");

    assert_eq!(video.id, ZOO_VIDEO_ID);
    assert!(!video.title.is_empty(), "expected a title");
    assert!(!video.formats.is_empty(), "expected downloadable formats");

    println!(
        "resolved {}: {} ({} formats)",
        video.id,
        video.title,
        video.formats.len()
    );
}

#[tokio::test]
#[ignore = "real network: downloads video audio through yt-dlp and transcodes with ffmpeg"]
async fn download_mp3_writes_valid_mp3_at_requested_path_with_progress() {
    let youtube = client().await;
    let video = youtube.resolve(ZOO_VIDEO_ID).await.expect("resolve failed");

    let temp = tempfile::tempdir().expect("create temp dir");
    let dest = temp.path().join("me-at-the-zoo.mp3");

    let progress_calls = Arc::new(AtomicUsize::new(0));
    let out_of_range = Arc::new(AtomicBool::new(false));
    let calls = Arc::clone(&progress_calls);
    let bad = Arc::clone(&out_of_range);

    let path = youtube
        .download_mp3(&video, dest.clone(), move |fraction| {
            if !fraction.is_finite() || !(0.0..=1.0).contains(&fraction) {
                bad.store(true, Ordering::SeqCst);
            }
            calls.fetch_add(1, Ordering::SeqCst);
        })
        .await
        .expect("MP3 download failed");

    assert_eq!(path, dest, "download must land at the requested path");
    assert!(
        !out_of_range.load(Ordering::SeqCst),
        "progress fraction must stay within 0.0..=1.0"
    );
    let progress_callbacks = progress_calls.load(Ordering::SeqCst);
    assert!(
        progress_callbacks >= 1,
        "expected at least one progress callback"
    );

    let bytes = std::fs::read(&dest).expect("read downloaded MP3");
    assert!(
        bytes.len() > 10 * 1024,
        "expected a file larger than 10 KB, got {} bytes",
        bytes.len()
    );

    let starts_with_id3 = bytes.starts_with(b"ID3");
    let starts_with_mpeg_sync = bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xF0) == 0xE0;
    assert!(
        starts_with_id3 || starts_with_mpeg_sync,
        "expected ID3 tag or MPEG frame sync, got {:02x?}",
        &bytes[..bytes.len().min(4)]
    );

    println!(
        "downloaded {}: {} bytes, id3={starts_with_id3}, mpeg_sync={starts_with_mpeg_sync}, cover_art_apic={}, progress_callbacks={progress_callbacks}",
        path.display(),
        bytes.len(),
        has_id3_apic_frame(&bytes),
    );
}

#[tokio::test]
#[ignore = "real network: first client construction may install binaries into ./libs"]
async fn second_client_construction_reuses_binaries_without_downloading() {
    // Make sure the binaries exist (installing them on the first run).
    let _ = client().await;

    let yt_dlp = binary_path("yt-dlp");
    let ffmpeg = binary_path("ffmpeg");
    let before_yt_dlp = modified_time(&yt_dlp);
    let before_ffmpeg = modified_time(&ffmpeg);

    let _second = Youtube::with_auto_binaries(libs_dir(), downloads_dir())
        .await
        .expect("second client construction failed");

    assert_eq!(
        modified_time(&yt_dlp),
        before_yt_dlp,
        "yt-dlp binary was downloaded or rewritten by the second construction"
    );
    assert_eq!(
        modified_time(&ffmpeg),
        before_ffmpeg,
        "ffmpeg binary was downloaded or rewritten by the second construction"
    );

    println!(
        "existing binaries reused: {} and {}",
        yt_dlp.display(),
        ffmpeg.display()
    );
}
