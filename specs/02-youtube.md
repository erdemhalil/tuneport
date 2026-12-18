# Spec: YouTube Client (`tuneport-core::youtube`)

Owner: the M1 agent. Reviewer: apply the Acceptance section as the PR
checklist. Read `00-charter.md` and `01-architecture.md` first.

## Purpose

Wrap the `yt-dlp` crate (boul2gom, crates.io `yt-dlp` v2.x, feature
`rustls` + default `cache-memory`) so the rest of the system sees three
operations and never touches the extractor directly: search, resolve,
download-as-MP3. This replaces both the YouTube Data API (no API key) and
the old `spawn("yt-dlp")` worker.

## Public API (suggested shape)

Signatures may flex; the behavior rules below are what reviewers hold
you to.

```rust
pub struct Youtube { /* wraps yt_dlp::Downloader */ }

impl Youtube {
    /// Auto-installs yt-dlp + ffmpeg binaries into `binaries_dir` on
    /// first use; reuses existing binaries otherwise. `output_dir` is the
    /// default download root (the queue always passes explicit paths).
    pub async fn with_auto_binaries(binaries_dir, output_dir) -> Result<Self>;

    /// Search YouTube; returns up to `limit` available results in
    /// relevance order. Empty/whitespace query returns an empty vec.
    pub async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>>;

    /// Resolve a video by bare 11-char ID or absolute URL to full
    /// metadata. Anything else is an InvalidVideoRef error.
    pub async fn resolve(&self, id_or_url: &str) -> Result<Video>;

    /// Download the audio stream as MP3 at `dest` (a full path),
    /// embedding the video thumbnail as cover art, reporting progress as
    /// a 0.0..=1.0 fraction. Returns the actual file path.
    pub async fn download_mp3(&self, video: &Video, dest, progress: F)
        -> Result<PathBuf>;
}

pub struct SearchResult {
    pub video_id: String,
    pub title: String,
    pub channel: Option<String>,
    pub duration_secs: Option<u64>,
    pub thumbnail: Option<String>,
    pub url: String,
}
```

## Behavior rules

1. `search` filters out unavailable entries (private/deleted) using the
   playlist entry availability field.
2. `resolve` canonicalizes bare IDs to `https://www.youtube.com/watch?v=ID`
   and passes absolute URLs through unchanged; no URL parsing beyond
   that (the old app's host-allowlist is unnecessary — we resolve, then
   download by video id).
3. `download_mp3` is audio-only (`.mp3` destination implies it in the
   crate; set the mode explicitly anyway) with `AudioQuality::Best`.
4. Progress fractions are reported but never fabricated: if the callback
   never fires, progress stays 0.
5. Errors from the crate are wrapped in the core error enum with the video
   id and operation in context; the original error is the `source`.

## Quality decision

The crate's fluent builder does not expose an MP3 bitrate; the old app
used `--audio-quality 320K`. Accept the crate default for now.
**Validate-first:** inspect a downloaded file's actual bitrate during M1
acceptance. If it is consistently below 192 kbps on best-audio sources,
report to the owner with options (crate `PostProcessConfig` bitrate vs.
raw-args passthrough) — do not pick one silently.

## Validate-first assumptions

Record each result in the M1 PR (this is the milestone's purpose):

- [x] Binary auto-install works on Windows (downloads yt-dlp.exe + ffmpeg
      from GitHub release assets into the configured dir).
- [x] A second run reuses existing binaries without network access.
- [x] An absolute `dest` path is honored directly (not joined under the
      output dir).
- [x] Search entries include durations on flat results.
- [x] The progress callback fires during downloads.
- [x] Search works without cookies for public music content.

If any assumption fails, stop and write the finding in the PR with a
proposed fallback; the subprocess fallback (below) needs owner approval.

## Validation record (2026-12-19)

Validated on Windows in worktree `tuneport-m1d` with `./libs` and
`./downloads` absent before the first run. No wrapper or test changes were
needed.

- **Network tests:** `cargo test -p tuneport-core --test youtube_network
  -- --ignored --nocapture --test-threads=1` → 4 passed, 0 failed (30.51s,
  2026-12-19). First run auto-installed the binaries into `./libs`.
- **Binary auto-install:** `./libs/yt-dlp.exe` — 23,676,803 bytes, mtime
  `2026-12-18T22:26:43Z`, version 2026.12.12 (`yt-dlp/yt-dlp` GitHub
  release asset); `./libs/ffmpeg.exe` — 59,771,904 bytes, mtime
  `2026-12-18T22:26:59Z`, version 9.0.2 (crate's `boul2gom/ffmpeg-builds`
  GitHub release asset). Both appeared during the first test run.
- **Binary reuse:** test `second_client_construction_reuses_binaries_without_downloading`
  passed; sizes and mtimes of both binaries were unchanged after the test's
  second `Youtube::with_auto_binaries` and after the example search and
  download runs (`--out ./downloads` and `--out <absolute temp dir>`). Crate
  code path (v2.11.1): `Downloader::with_new_binaries` checks
  `yt-dlp.exe`/`ffmpeg.exe` existence and skips the installer when present.
- **Absolute `dest`:** network test passed with `dest` in a temp directory
  while the client's `output_dir` was `./downloads` (`path == dest`; file
  read back from `dest`). Example `download jNQXAC9IVRw --out <abs temp>`
  saved directly to that absolute path; `--out ./downloads` saved under the
  worktree at `./downloads/jNQXAC9IVRw.mp3`.
- **Search durations:** "Me at the zoo" searches returned 5 results, all
  with durations — example 19, 32, 45, 16, 240 s; test run 19, 32, 45, 16,
  213 s. Music query "Never Gonna Give You Up Rick Astley" returned 3
  results, all with durations (214 s).
- **Progress callback:** network test observed 4 callbacks, all within
  `0.0..=1.0`; example printed 3%, 100%, 100%, 100% (4 callbacks). Coarse
  granularity, reported not fabricated (behavior rule 4).
- **Search without cookies:** wrapper sets no cookies/netrc/browser-cookie
  options; public searches ("Me at the zoo", "Never Gonna Give You Up Rick
  Astley"), resolve, and download all succeeded. No YouTube Data API usage
  or `YOUTUBE_API_KEY` anywhere in `crates/`.
- **MP3 bitrate / cover art (Quality decision):** downloaded
  `jNQXAC9IVRw.mp3` is 480,182 bytes. `./libs/ffmpeg.exe -hide_banner -i`
  reports audio stream `mp3 ... 44100 Hz, stereo, fltp, 192 kb/s` (container
  201 kb/s), duration `00:00:19.06`. Header starts `49 44 33 04` (ID3v2.4);
  APIC frame present at offset 271 (`image/jpeg`, attached pic 480x360
  "Cover (front)"; test printed `cover_art_apic=true`). The crate's MP3
  transcode hardcodes ffmpeg args `-vn -c:a libmp3lame -b:a 192k`, so output
  is 192 kbps, not below 192 kbps — the Quality decision's owner-report
  trigger does not fire. This matches the crate default rather than the old
  app's 320K; no bitrate change made.
- **Other observation:** flat search results reported `thumbnail: None`
  (field is optional in `SearchResult`; no acceptance criterion depends on
  it).

## Acceptance (reviewer checklist)

- [ ] Unit tests: id/URL canonicalization (bare id, URL passthrough,
      empty, garbage), empty-query search short-circuit.
- [ ] `#[ignore]` network tests, run and results recorded in the PR:
      - [ ] search "Me at the zoo" returns ≥1 available result with id,
            title, url; durations present.
      - [ ] resolve `jNQXAC9IVRw` by bare id; `video.id == "jNQXAC9IVRw"`.
      - [ ] download of it produces a file > 10 KB starting with an ID3
            tag or MPEG frame sync (`FF Ex`), with ≥1 progress callback,
            at the requested path.
      - [ ] a second client construction in the same binaries dir makes no
            network download of binaries (compare binary mtimes).
- [ ] A runnable example `cargo run -p tuneport-core --example download`
      with `search <query> [--limit N]` and
      `download <url-or-id> [--out DIR]` subcommands exists and works.
- [ ] No YouTube Data API usage anywhere; no `YOUTUBE_API_KEY` needed.
- [ ] All cross-cutting rules of `01-architecture.md` hold (errors,
      tracing, no runtime creation in core).

## Out of scope

Video downloads; playlists/channels; live streams; cookies or
browser-cookie import; age-restricted content workarounds; download
resume; proxy support. The wrapper exposes exactly the three operations
above.

## Fallback (owner-gated)

If the crate is unusable on Windows, fall back to spawning the yt-dlp
binary directly (parity with the old worker's argument set) behind the
same public API, and re-add a search mechanism (yt-dlp `ytsearch` still
works without the Data API). This changes the GPL posture (process
boundary instead of linking) — owner signs off before the switch.
