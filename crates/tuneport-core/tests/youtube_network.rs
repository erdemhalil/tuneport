//! Real-network integration tests for the `tuneport_core::youtube` wrapper.
//!
//! Every network test is ignored so normal `cargo test` never touches the
//! network; pure MP3/ID3 parser tests below run normally. Run before milestone
//! sign-off with:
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

fn synchsafe_size(bytes: &[u8]) -> Option<usize> {
    let bytes: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    Some(
        ((usize::from(bytes[0]) & 0x7f) << 21)
            | ((usize::from(bytes[1]) & 0x7f) << 14)
            | ((usize::from(bytes[2]) & 0x7f) << 7)
            | (usize::from(bytes[3]) & 0x7f),
    )
}

/// Returns the end offset of an ID3v2 tag at the start of `bytes`, or 0 when
/// no ID3v2 tag is present.
fn id3v2_tag_end(bytes: &[u8]) -> usize {
    if bytes.len() < 10 || &bytes[..3] != b"ID3" {
        return 0;
    }
    let Some(tag_size) = synchsafe_size(&bytes[6..10]) else {
        return 0;
    };
    let footer = if bytes[5] & 0x10 != 0 { 10 } else { 0 };
    (10 + tag_size + footer).min(bytes.len())
}

/// Finds an ID3v2 frame payload by its 4-byte frame id in the tag at the start
/// of `bytes`. Supports ID3v2.4 synchsafe frame sizes (with big-endian sizes
/// for older versions).
fn id3_frame_payload<'a>(bytes: &'a [u8], frame_id: &[u8; 4]) -> Option<&'a [u8]> {
    if bytes.len() < 10 || &bytes[..3] != b"ID3" {
        return None;
    }
    let major_version = bytes[3];
    let tag_end = id3v2_tag_end(bytes);
    let mut offset = 10;

    if bytes[5] & 0x40 != 0 {
        // Extended header: skip its declared size.
        let ext_size = if major_version == 4 {
            synchsafe_size(bytes.get(offset..)?)?
        } else {
            usize::try_from(u32::from_be_bytes(
                bytes.get(offset..offset + 4)?.try_into().ok()?,
            ))
            .ok()?
        };
        offset += if major_version == 4 {
            ext_size
        } else {
            ext_size + 4
        };
    }

    while offset + 10 <= tag_end {
        let id = &bytes[offset..offset + 4];
        if id[0] == 0 {
            break;
        }
        let size = if major_version == 4 {
            synchsafe_size(&bytes[offset + 4..offset + 8])?
        } else {
            usize::try_from(u32::from_be_bytes(
                bytes[offset + 4..offset + 8].try_into().ok()?,
            ))
            .ok()?
        };
        let payload_start = offset + 10;
        let payload_end = payload_start.checked_add(size)?.min(tag_end);
        if id == frame_id {
            return Some(&bytes[payload_start..payload_end]);
        }
        offset = payload_start + size;
    }
    None
}

/// Decoded MPEG audio frame header fields needed to verify output bitrate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mp3FrameHeader {
    mpeg1: bool,
    layer_iii: bool,
    bitrate_kbps: u16,
    sample_rate_hz: u32,
}

/// Parses the first valid MPEG-1/MPEG-2/MPEG-2.5 Layer III frame header after
/// any ID3v2 tag.
fn first_mp3_frame_header(bytes: &[u8]) -> Option<Mp3FrameHeader> {
    const MPEG1_LAYER3_KBPS: [u16; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const MPEG2_LAYER3_KBPS: [u16; 16] = [
        0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
    ];
    const MPEG1_SAMPLE_RATES: [u32; 4] = [44_100, 48_000, 32_000, 0];
    const MPEG2_SAMPLE_RATES: [u32; 4] = [22_050, 24_000, 16_000, 0];
    const MPEG25_SAMPLE_RATES: [u32; 4] = [11_025, 12_000, 8_000, 0];

    let start = id3v2_tag_end(bytes);
    let data = bytes.get(start..)?;

    for window in data.windows(4) {
        let (b0, b1, b2) = (window[0], window[1], window[2]);
        // 11-bit frame sync: 0xFF Ex.
        if b0 != 0xFF || (b1 & 0xE0) != 0xE0 {
            continue;
        }
        let version = (b1 >> 3) & 0x03;
        let layer_bits = (b1 >> 1) & 0x03;
        // Version 01 is reserved; layer bits 01 = Layer III (MP3).
        if version == 0b01 || layer_bits != 0b01 {
            continue;
        }
        let bitrate_index = usize::from((b2 >> 4) & 0x0F);
        let sample_rate_index = usize::from((b2 >> 2) & 0x03);
        if bitrate_index == 0 || bitrate_index == 15 || sample_rate_index == 3 {
            continue;
        }
        let mpeg1 = version == 0b11;
        let (bitrate_kbps, sample_rate_hz) = if mpeg1 {
            (
                MPEG1_LAYER3_KBPS[bitrate_index],
                MPEG1_SAMPLE_RATES[sample_rate_index],
            )
        } else {
            let sample_rates = if version == 0b10 {
                MPEG2_SAMPLE_RATES
            } else {
                MPEG25_SAMPLE_RATES
            };
            (
                MPEG2_LAYER3_KBPS[bitrate_index],
                sample_rates[sample_rate_index],
            )
        };
        return Some(Mp3FrameHeader {
            mpeg1,
            layer_iii: true,
            bitrate_kbps,
            sample_rate_hz,
        });
    }
    None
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

    let frame = first_mp3_frame_header(&bytes)
        .unwrap_or_else(|| panic!("expected an MPEG audio frame header in {}", dest.display()));
    assert!(
        frame.mpeg1 && frame.layer_iii,
        "expected MPEG-1 Layer III MP3 frames, got {frame:?}"
    );
    assert_eq!(
        frame.bitrate_kbps, 320,
        "expected a 320 kbps MP3 (LAME max), got {frame:?}"
    );

    let cover_art_apic = id3_frame_payload(&bytes, b"APIC").filter(|payload| !payload.is_empty());
    let title_frame = id3_frame_payload(&bytes, b"TIT2").filter(|payload| payload.len() > 1);
    let artist_frame = id3_frame_payload(&bytes, b"TPE1").filter(|payload| payload.len() > 1);
    assert!(
        cover_art_apic.is_some(),
        "expected embedded cover art (ID3 APIC frame) in {}",
        dest.display()
    );
    assert!(
        title_frame.is_some(),
        "expected title metadata (ID3 TIT2 frame) in {}",
        dest.display()
    );
    assert!(
        artist_frame.is_some(),
        "expected artist metadata (ID3 TPE1 frame) in {}",
        dest.display()
    );

    println!(
        "downloaded {}: {} bytes, id3={starts_with_id3}, mpeg_sync={starts_with_mpeg_sync}, bitrate_kbps={}, mpeg1_layer3={}, sample_rate_hz={}, cover_art_apic={}, title_frame={}, artist_frame={}, progress_callbacks={progress_callbacks}",
        path.display(),
        bytes.len(),
        frame.bitrate_kbps,
        frame.mpeg1 && frame.layer_iii,
        frame.sample_rate_hz,
        cover_art_apic.is_some(),
        title_frame.is_some(),
        artist_frame.is_some(),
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

fn synchsafe_bytes(value: usize) -> [u8; 4] {
    [
        ((value >> 21) & 0x7f) as u8,
        ((value >> 14) & 0x7f) as u8,
        ((value >> 7) & 0x7f) as u8,
        (value & 0x7f) as u8,
    ]
}

#[test]
fn mp3_frame_parser_recognizes_mpeg1_layer3_320k_after_id3v2() {
    let mut bytes = vec![b'I', b'D', b'3', 4, 0, 0];
    bytes.extend_from_slice(&synchsafe_bytes(0));
    // 0xFFFB = MPEG-1 Layer III; 0xE0 = bitrate index 14 (320 kbps), 44.1 kHz.
    bytes.extend_from_slice(&[0xFF, 0xFB, 0xE0, 0x00]);

    let frame = first_mp3_frame_header(&bytes).expect("valid 320 kbps frame header");
    assert!(frame.mpeg1 && frame.layer_iii);
    assert_eq!(frame.bitrate_kbps, 320);
    assert_eq!(frame.sample_rate_hz, 44_100);

    // 0xFFFB 0xB0 = MPEG-1 Layer III, bitrate index 11 (192 kbps).
    let mut lower = vec![0xFF, 0xFB, 0xB0, 0x00];
    assert_eq!(
        first_mp3_frame_header(&lower)
            .expect("valid 192 kbps frame header")
            .bitrate_kbps,
        192
    );
    lower.clear();
    assert!(first_mp3_frame_header(&lower).is_none());
}

#[test]
fn id3_parser_finds_frames_in_id3v24_tag() {
    let mut tag_body = Vec::new();
    tag_body.extend_from_slice(b"TIT2");
    tag_body.extend_from_slice(&synchsafe_bytes(3));
    tag_body.extend_from_slice(&[0, 0]);
    tag_body.extend_from_slice(&[3, b'h', b'i']);

    tag_body.extend_from_slice(b"APIC");
    tag_body.extend_from_slice(&synchsafe_bytes(2));
    tag_body.extend_from_slice(&[0, 0]);
    tag_body.extend_from_slice(&[0, 0xAA]);

    let mut bytes = vec![b'I', b'D', b'3', 4, 0, 0];
    bytes.extend_from_slice(&synchsafe_bytes(tag_body.len()));
    bytes.extend_from_slice(&tag_body);
    bytes.extend_from_slice(&[0xFF, 0xFB, 0xE0, 0x00]);

    assert_eq!(
        id3_frame_payload(&bytes, b"TIT2"),
        Some(&[3, b'h', b'i'][..])
    );
    assert_eq!(id3_frame_payload(&bytes, b"APIC"), Some(&[0, 0xAA][..]));
    assert!(id3_frame_payload(&bytes, b"TPE1").is_none());
}
