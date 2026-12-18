//! Dev driver for the `tuneport-core` YouTube client.
//!
//! ```text
//! cargo run -p tuneport-core --example download -- search <query> [--limit N]
//! cargo run -p tuneport-core --example download -- download <url-or-id> [--out DIR]
//! ```
//!
//! Downloads encode best-source audio to a 320 kbps MP3 with embedded cover art.
//!
//! Binaries (yt-dlp + ffmpeg) auto-install into local `./libs` on first use;
//! downloads land in `./downloads` unless `--out` is given. The example owns
//! its Tokio runtime; core never creates one.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use tuneport_core::youtube::Youtube;
use tuneport_core::{Error, sanitize_track_filename};

const LIBS_DIR: &str = "libs";
const DEFAULT_OUT_DIR: &str = "downloads";
const DEFAULT_SEARCH_LIMIT: usize = 5;

const USAGE: &str = "\
Tuneport YouTube client dev driver

Usage:
  cargo run -p tuneport-core --example download -- search <query> [--limit N]
  cargo run -p tuneport-core --example download -- download <url-or-id> [--out DIR]

Commands:
  search                 Search YouTube and print up to N available results
  download               Resolve a video id/URL and download its audio as a 320 kbps MP3

Options:
  --limit <N>            Maximum number of search results (default: 5)
  --out <DIR>            Output directory for downloaded MP3 files (default: ./downloads)
  -h, --help             Show this help

yt-dlp and ffmpeg auto-install into ./libs on first use and are reused afterwards.
";

enum Command {
    Search { query: String, limit: usize },
    Download { target: String, out_dir: PathBuf },
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Option<Command>, String> {
    let mut args = args;
    let Some(subcommand) = args.next() else {
        return Err("missing subcommand (expected `search` or `download`)".to_owned());
    };
    let rest: Vec<String> = args.collect();

    match subcommand.as_str() {
        "-h" | "--help" | "help" => Ok(None),
        "search" => parse_search(rest),
        "download" => parse_download(rest),
        other => Err(format!(
            "unknown subcommand `{other}` (expected `search` or `download`)"
        )),
    }
}

fn parse_search(args: Vec<String>) -> Result<Option<Command>, String> {
    let mut limit = DEFAULT_SEARCH_LIMIT;
    let mut positionals: Vec<String> = Vec::new();
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--limit" => {
                let value = args
                    .next()
                    .ok_or_else(|| "`--limit` requires a value".to_owned())?;
                limit = parse_limit(&value)?;
            }
            other if other.starts_with("--limit=") => {
                limit = parse_limit(&other["--limit=".len()..])?;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`"));
            }
            _ => positionals.push(arg),
        }
    }

    let query = positionals.join(" ");
    if query.trim().is_empty() {
        return Err("`search` requires a non-empty query".to_owned());
    }

    Ok(Some(Command::Search { query, limit }))
}

fn parse_limit(value: &str) -> Result<usize, String> {
    value
        .parse::<usize>()
        .map_err(|_| format!("`--limit` expects a non-negative integer, got `{value}`"))
}

fn parse_download(args: Vec<String>) -> Result<Option<Command>, String> {
    let mut out_dir = PathBuf::from(DEFAULT_OUT_DIR);
    let mut positionals: Vec<String> = Vec::new();
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--out" => {
                out_dir = PathBuf::from(
                    args.next()
                        .ok_or_else(|| "`--out` requires a directory".to_owned())?,
                );
            }
            other if other.starts_with("--out=") => {
                out_dir = PathBuf::from(&other["--out=".len()..]);
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`"));
            }
            _ => positionals.push(arg),
        }
    }

    let target = match positionals.as_slice() {
        [target] if !target.trim().is_empty() => target.clone(),
        _ => return Err("`download` requires exactly one `<url-or-id>`".to_owned()),
    };

    Ok(Some(Command::Download { target, out_dir }))
}

fn format_duration(seconds: Option<u64>) -> String {
    match seconds {
        Some(total) => format!("{}:{:02} ({total}s)", total / 60, total % 60),
        None => "duration unknown".to_owned(),
    }
}

async fn run(command: Command) -> Result<(), Error> {
    match command {
        Command::Search { query, limit } => run_search(&query, limit).await,
        Command::Download { target, out_dir } => run_download(&target, out_dir).await,
    }
}

async fn run_search(query: &str, limit: usize) -> Result<(), Error> {
    let youtube = Youtube::with_auto_binaries(LIBS_DIR, DEFAULT_OUT_DIR).await?;
    let results = youtube.search(query, limit).await?;

    if results.is_empty() {
        println!("No results for \"{query}\".");
        return Ok(());
    }

    println!("{} result(s) for \"{}\":", results.len(), query);
    for (index, result) in results.iter().enumerate() {
        println!(
            "{}. {} [{}] ({})",
            index + 1,
            result.title,
            result.channel.as_deref().unwrap_or("unknown channel"),
            format_duration(result.duration_secs),
        );
        println!("   id: {}", result.video_id);
        println!("   url: {}", result.url);
        if let Some(thumbnail) = &result.thumbnail {
            println!("   thumbnail: {thumbnail}");
        }
    }

    Ok(())
}

async fn run_download(target: &str, out_dir: PathBuf) -> Result<(), Error> {
    let youtube = Youtube::with_auto_binaries(LIBS_DIR, out_dir.clone()).await?;
    let video = youtube.resolve(target).await?;

    println!("Resolved video:");
    println!("  id: {}", video.id);
    println!("  title: {}", video.title);
    println!(
        "  channel: {}",
        video.channel.as_deref().unwrap_or("unknown channel")
    );
    println!(
        "  duration: {}",
        video
            .duration
            .map_or_else(|| "unknown".to_owned(), |seconds| format!("{seconds}s"))
    );

    let safe_id = sanitize_track_filename(&video.id);
    let filename = if safe_id.is_empty() {
        "download.mp3".to_owned()
    } else {
        format!("{safe_id}.mp3")
    };
    let dest = out_dir.join(filename);
    let progress_label = video.id.clone();

    let result = youtube
        .download_mp3(&video, dest, move |fraction| {
            print!(
                "\rDownloading {progress_label}.mp3: {:>3.0}%",
                fraction * 100.0
            );
            let _ = std::io::stdout().flush();
        })
        .await;
    println!();

    let path = result?;
    println!("Saved MP3: {}", path.display());
    Ok(())
}

fn main() -> ExitCode {
    let command = match parse_args(std::env::args().skip(1)) {
        Ok(Some(command)) => command,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("error: {message}");
            eprintln!();
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("error: failed to create Tokio runtime: {error}");
            return ExitCode::FAILURE;
        }
    };

    match runtime.block_on(run(command)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
