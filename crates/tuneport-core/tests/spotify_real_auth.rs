//! `#[ignore]` real-auth Spotify library integration test (M2c).
//!
//! Run manually by the owner/lead outside CI:
//!
//! ```powershell
//! $env:Path = "$env:USERPROFILE\.cargo\bin;" + $env:Path
//! $env:TUNEPORT_SPOTIFY_CLIENT_ID = "<dashboard app client id>"
//! cargo test -p tuneport-core --test spotify_real_auth -- --ignored --nocapture
//! ```
//!
//! Prerequisites:
//! - The Spotify dashboard app has `http://127.0.0.1:8765/callback` registered
//!   as an exact redirect URI (the client id is not a secret; no client secret
//!   or refresh token is ever printed).
//! - Port 8765 is free and a browser is available to complete the PKCE login.
//!
//! The refresh token is stored only in a unique temporary directory that is
//! removed when the test finishes. The summary printed to stdout is safe to
//! paste into the PR as real-network evidence.

use std::io::Write as _;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use tuneport_core::spotify::{DEFAULT_REDIRECT_URI, SpotifyClient, SpotifyClientConfig};
use tuneport_core::{CollectionKind, LIKED_SONGS_COLLECTION_ID, LIKED_SONGS_NAME, Track};

struct TempTokenDir {
    path: PathBuf,
}

impl Drop for TempTokenDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn track_line(track: &Track) -> String {
    format!(
        "id={} name={:?} artists={:?} album={:?} explicit={} duration_ms={} art={}",
        track.id,
        track.name,
        track.artists,
        track.album_name,
        track.explicit,
        track.duration_ms,
        if track.album_art.is_some() {
            "present"
        } else {
            "none"
        }
    )
}

#[tokio::test]
#[ignore = "real auth/network: opens a browser for Spotify PKCE login and calls api.spotify.com (owner-run only)"]
async fn real_auth_library_browse_totals_and_pagination_are_consistent() {
    let client_id = std::env::var("TUNEPORT_SPOTIFY_CLIENT_ID")
        .expect("set TUNEPORT_SPOTIFY_CLIENT_ID to the dashboard app client id");
    let client_id = client_id.trim();
    assert!(
        !client_id.is_empty(),
        "TUNEPORT_SPOTIFY_CLIENT_ID must not be empty"
    );

    let mut config = SpotifyClientConfig::new(client_id).expect("resolve Spotify client config");
    assert_eq!(config.redirect_uri, DEFAULT_REDIRECT_URI);

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp_dir =
        std::env::temp_dir().join(format!("tuneport-real-auth-{}-{stamp}", std::process::id()));
    config.token_file = temp_dir.join("spotify_token.json");
    let _cleanup = TempTokenDir { path: temp_dir };

    println!("=== Tuneport M2c real-auth Spotify library check ===");
    println!("client_id: present");
    println!("redirect_uri: {}", config.redirect_uri);
    println!(
        "token_file: {} (temporary, removed after test)",
        config.token_file.display()
    );
    println!("step 1/4: opening browser for PKCE sign-in and waiting for loopback callback...");
    let _ = std::io::stdout().flush();

    let client = SpotifyClient::authorize(config)
        .await
        .expect("Spotify PKCE authorize flow failed");
    println!("authorize: completed");

    // 2/4: collections page (Liked Songs first, then playlists).
    let collections_limit = 50u32;
    let collections_page = client
        .collections(collections_limit, 0)
        .await
        .expect("list collections failed");
    assert_eq!(
        collections_page.offset, 0,
        "collections offset echo mismatch"
    );
    assert_eq!(
        collections_page.limit, collections_limit,
        "collections limit echo mismatch"
    );
    let liked_collection = collections_page
        .collections
        .first()
        .expect("collections page must include Liked Songs first");
    assert_eq!(liked_collection.id, LIKED_SONGS_COLLECTION_ID);
    assert_eq!(liked_collection.kind, CollectionKind::LikedSongs);
    assert_eq!(liked_collection.name, LIKED_SONGS_NAME);
    let playlists: Vec<_> = collections_page.collections.iter().skip(1).collect();
    assert!(
        playlists
            .iter()
            .all(|collection| collection.kind == CollectionKind::Playlist),
        "every collection after Liked Songs must be a playlist"
    );
    assert!(collections_page.total >= 1);
    if collections_page.total <= u64::from(collections_limit) {
        assert_eq!(
            collections_page.collections.len() as u64,
            collections_page.total,
            "collection page total must match returned collections when all fit on one page"
        );
    }
    println!(
        "collections: total={} returned={} liked_first=true liked_track_count={}",
        collections_page.total,
        collections_page.collections.len(),
        liked_collection.track_count
    );
    for (index, collection) in collections_page.collections.iter().enumerate() {
        println!(
            "  collections[{index}]: id={} kind={:?} name={:?} owner={:?} art={} track_count={}",
            collection.id,
            collection.kind,
            collection.name,
            collection.owner,
            if collection.art.is_some() {
                "present"
            } else {
                "none"
            },
            collection.track_count
        );
    }

    // 3/4: first page of Liked Songs + a second-page offset check when applicable.
    let liked_limit = 50u32;
    let liked_page = client
        .liked_tracks(liked_limit, 0)
        .await
        .expect("liked tracks page failed");
    assert_eq!(liked_page.offset, 0, "liked page offset echo mismatch");
    assert_eq!(
        liked_page.limit, liked_limit,
        "liked page limit echo mismatch"
    );
    assert_eq!(
        liked_page.total, liked_collection.track_count,
        "liked page total must match Liked Songs collection track_count"
    );
    assert!((liked_page.tracks.len() as u64) <= liked_page.total);
    assert!((liked_page.tracks.len() as u64) <= u64::from(liked_limit));
    if liked_page.total == 0 {
        assert!(
            liked_page.tracks.is_empty(),
            "empty liked library must return no tracks"
        );
    } else {
        assert!(
            !liked_page.tracks.is_empty(),
            "non-empty liked library must return at least one track on the first page"
        );
    }
    println!(
        "liked_tracks: limit={} offset={} total={} returned={}",
        liked_page.limit,
        liked_page.offset,
        liked_page.total,
        liked_page.tracks.len()
    );
    if let Some(first) = liked_page.tracks.first() {
        println!("  liked_tracks[0]: {}", track_line(first));
    }
    if liked_page.total > u64::from(liked_limit) {
        let second_page = client
            .liked_tracks(liked_limit, u64::from(liked_limit))
            .await
            .expect("second liked tracks page failed");
        assert_eq!(second_page.offset, u64::from(liked_limit));
        assert_eq!(second_page.limit, liked_limit);
        assert_eq!(second_page.total, liked_page.total);
        assert!(
            !second_page.tracks.is_empty(),
            "second liked page must contain tracks when total exceeds the page limit"
        );
        println!(
            "liked_tracks_second_page: limit={} offset={} total={} returned={}",
            second_page.limit,
            second_page.offset,
            second_page.total,
            second_page.tracks.len()
        );
    } else {
        println!(
            "liked_tracks_second_page: skipped (total {} <= limit {})",
            liked_page.total, liked_limit
        );
    }

    // 4/4: first page of the first playlist collection (if any).
    println!("playlist_tracks:");
    if let Some(playlist) = playlists.first() {
        let playlist_limit = 50u32;
        let playlist_page = client
            .playlist_tracks(&playlist.id, playlist_limit, 0)
            .await
            .expect("playlist tracks page failed");
        assert_eq!(playlist_page.offset, 0, "playlist offset echo mismatch");
        assert_eq!(
            playlist_page.limit, playlist_limit,
            "playlist limit echo mismatch"
        );
        assert_eq!(
            playlist_page.total, playlist.track_count,
            "playlist page total must match collection track_count"
        );
        assert!((playlist_page.tracks.len() as u64) <= playlist_page.total);
        assert!((playlist_page.tracks.len() as u64) <= u64::from(playlist_limit));
        println!(
            "  playlist: id={} name={:?} track_count={}",
            playlist.id, playlist.name, playlist.track_count
        );
        println!(
            "  first_page: limit={} offset={} total={} returned={} total_matches_collection=true",
            playlist_page.limit,
            playlist_page.offset,
            playlist_page.total,
            playlist_page.tracks.len()
        );
        if let Some(first) = playlist_page.tracks.first() {
            println!("  first_track: {}", track_line(first));
        }
    } else {
        assert_eq!(
            collections_page.total, 1,
            "no playlist collections returned but collections total > 1"
        );
        println!("  skipped (no playlist collections; library has only Liked Songs)");
    }

    println!("pagination_consistent: true");
    println!("RESULT: PASS");
}
