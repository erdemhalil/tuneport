//! Read-only Spotify library browsing (parity P7, `specs/04-spotify.md`).
//!
//! Ported behavior from `src/server/services/spotifyService.ts`:
//! - collections are a 1-item `/v1/me/tracks` probe for the Liked Songs count
//!   plus a `/v1/me/playlists` page, with the virtual Liked Songs collection
//!   prepended;
//! - tracks pages come from `/v1/me/tracks` for Liked Songs and
//!   `/v1/playlists/{id}/tracks` for playlists;
//! - track mapping follows `mapSpotifyTrack` (all artist names, album name,
//!   first album image, duration, explicit flag); entries whose `track` is
//!   null, local, or not a track are skipped instead of failing the page.
//!
//! Limits and offsets are validated/scoped here rather than relying on the
//! caller: limits must be `1..=max` (50 for Liked Songs and the playlists page,
//! 100 for playlist tracks) and playlist ids must be non-empty ASCII
//! alphanumerics so they cannot alter the request path or query.

use serde::Deserialize;

use super::client::SpotifyClient;
use crate::error::{Error, Result};
use crate::model::{
    Collection, CollectionKind, CollectionPage, LIKED_SONGS_COLLECTION_ID, LIKED_SONGS_NAME, Track,
    TrackPage,
};

/// Maximum `limit` accepted for `/v1/me/tracks` (Liked Songs).
pub const MAX_LIKED_TRACKS_LIMIT: u32 = 50;

/// Maximum `limit` accepted for the `/v1/me/playlists` collections page.
pub const MAX_PLAYLISTS_LIMIT: u32 = 50;

/// Maximum `limit` accepted for `/v1/playlists/{id}/tracks`.
pub const MAX_PLAYLIST_TRACKS_LIMIT: u32 = 100;

/// Liked count probe path (parity with the TS service's 1-item probe).
const LIKED_COUNT_PROBE_PATH: &str = "/v1/me/tracks?limit=1&offset=0";

impl SpotifyClient {
    /// Returns one page of browse collections: the virtual Liked Songs
    /// collection first, followed by the playlists from
    /// `GET /v1/me/playlists?limit&offset`.
    ///
    /// `limit` must be in `1..=MAX_PLAYLISTS_LIMIT` and applies to the
    /// playlists request; Liked Songs is always prepended (TS parity), so a
    /// page can contain `limit + 1` collections. `total` counts Liked Songs
    /// plus all playlists (`1 + Spotify playlists total`, TS parity).
    /// `limit`/`offset` echo Spotify's response values (normally the request).
    pub async fn collections(&self, limit: u32, offset: u64) -> Result<CollectionPage> {
        validate_limit("collections", limit, MAX_PLAYLISTS_LIMIT)?;

        // TS parity: fetch the liked-count probe before the playlists page.
        let liked_probe: RawTracksPage = self.get_json(LIKED_COUNT_PROBE_PATH).await?;

        let playlists_path = format!("/v1/me/playlists?limit={limit}&offset={offset}");
        let raw_playlists: RawPlaylistsPage = self.get_json(&playlists_path).await?;
        Ok(map_collections_page(raw_playlists, liked_probe.total))
    }

    /// Returns one page of Liked Songs from `GET /v1/me/tracks?limit&offset`.
    ///
    /// `limit` must be in `1..=MAX_LIKED_TRACKS_LIMIT`.
    pub async fn liked_tracks(&self, limit: u32, offset: u64) -> Result<TrackPage> {
        validate_limit("liked tracks", limit, MAX_LIKED_TRACKS_LIMIT)?;
        let path = format!("/v1/me/tracks?limit={limit}&offset={offset}");
        self.tracks_page(&path).await
    }

    /// Returns one page of a playlist's tracks from
    /// `GET /v1/playlists/{playlist_id}/tracks?limit&offset`.
    ///
    /// `playlist_id` must be non-empty ASCII alphanumerics to keep the request
    /// path bounded to the playlist resource; `limit` must be in
    /// `1..=MAX_PLAYLIST_TRACKS_LIMIT`.
    pub async fn playlist_tracks(
        &self,
        playlist_id: &str,
        limit: u32,
        offset: u64,
    ) -> Result<TrackPage> {
        validate_playlist_id(playlist_id)?;
        validate_limit("playlist tracks", limit, MAX_PLAYLIST_TRACKS_LIMIT)?;
        let path = format!("/v1/playlists/{playlist_id}/tracks?limit={limit}&offset={offset}");
        self.tracks_page(&path).await
    }

    /// Returns one page of tracks for any collection id, dispatching
    /// `liked_songs` to [`SpotifyClient::liked_tracks`] and everything else
    /// to [`SpotifyClient::playlist_tracks`] (TS `getCollectionTracks` parity).
    pub async fn collection_tracks(
        &self,
        collection_id: &str,
        limit: u32,
        offset: u64,
    ) -> Result<TrackPage> {
        if collection_id == LIKED_SONGS_COLLECTION_ID {
            self.liked_tracks(limit, offset).await
        } else {
            self.playlist_tracks(collection_id, limit, offset).await
        }
    }

    async fn tracks_page(&self, path: &str) -> Result<TrackPage> {
        let raw: RawTracksPage = self.get_json(path).await?;
        let endpoint = self.api_url(path);
        map_tracks_page(raw, &endpoint)
    }
}

fn validate_limit(operation: &'static str, limit: u32, max: u32) -> Result<()> {
    if (1..=max).contains(&limit) {
        Ok(())
    } else {
        Err(Error::InvalidLimit {
            operation,
            limit,
            max,
        })
    }
}

fn validate_playlist_id(playlist_id: &str) -> Result<()> {
    if !playlist_id.is_empty() && playlist_id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        Ok(())
    } else {
        Err(Error::InvalidPlaylistId {
            id: playlist_id.to_owned(),
        })
    }
}

#[derive(Deserialize)]
struct RawImage {
    url: String,
}

#[derive(Deserialize)]
struct RawArtist {
    name: String,
}

#[derive(Deserialize)]
struct RawAlbum {
    name: String,
    #[serde(default)]
    images: Option<Vec<Option<RawImage>>>,
}

#[derive(Deserialize)]
struct RawPlaylistTracks {
    total: u64,
}

#[derive(Deserialize)]
struct RawOwner {
    #[serde(default)]
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct RawPlaylist {
    id: String,
    name: String,
    #[serde(default)]
    images: Option<Vec<Option<RawImage>>>,
    tracks: RawPlaylistTracks,
    #[serde(default)]
    owner: Option<RawOwner>,
}

#[derive(Deserialize)]
struct RawPlaylistsPage {
    items: Vec<RawPlaylist>,
    total: u64,
    limit: u32,
    offset: u64,
}

#[derive(Deserialize)]
struct RawTrackItem {
    #[serde(default)]
    track: Option<RawTrack>,
}

#[derive(Deserialize)]
struct RawTrack {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    artists: Option<Vec<RawArtist>>,
    #[serde(default)]
    album: Option<RawAlbum>,
    #[serde(default)]
    duration_ms: Option<u64>,
    #[serde(default)]
    explicit: Option<bool>,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    is_local: Option<bool>,
}

#[derive(Deserialize)]
struct RawTracksPage {
    #[serde(default)]
    items: Vec<Option<RawTrackItem>>,
    total: u64,
    limit: u32,
    offset: u64,
}

fn map_collections_page(page: RawPlaylistsPage, liked_track_count: u64) -> CollectionPage {
    let mut collections = Vec::with_capacity(page.items.len() + 1);
    collections.push(Collection {
        id: LIKED_SONGS_COLLECTION_ID.to_owned(),
        kind: CollectionKind::LikedSongs,
        name: LIKED_SONGS_NAME.to_owned(),
        owner: None,
        art: None,
        track_count: liked_track_count,
    });
    for playlist in page.items {
        let art = first_image_url(playlist.images);
        collections.push(Collection {
            id: playlist.id,
            kind: CollectionKind::Playlist,
            name: playlist.name,
            owner: playlist.owner.and_then(|owner| owner.display_name),
            art,
            track_count: playlist.tracks.total,
        });
    }
    CollectionPage {
        collections,
        total: page.total.saturating_add(1),
        limit: page.limit,
        offset: page.offset,
    }
}

fn map_tracks_page(page: RawTracksPage, endpoint: &str) -> Result<TrackPage> {
    let mut tracks = Vec::with_capacity(page.items.len());
    for item in page.items {
        let Some(item) = item else {
            continue;
        };
        let Some(raw) = item.track else {
            continue;
        };
        if raw.is_local == Some(true) {
            continue;
        }
        if raw.kind.as_deref().is_some_and(|kind| kind != "track") {
            continue;
        }

        let id = raw
            .id
            .filter(|id| !id.is_empty())
            .ok_or_else(|| shape_error(endpoint, "track entry is missing a non-empty id"))?;
        let name = raw
            .name
            .ok_or_else(|| shape_error(endpoint, "track entry is missing a name"))?;
        let artists = raw
            .artists
            .ok_or_else(|| shape_error(endpoint, "track entry is missing artists"))?
            .into_iter()
            .map(|artist| artist.name)
            .collect();
        let (album_name, album_art) = match raw.album {
            Some(album) => (Some(album.name), first_image_url(album.images)),
            None => (None, None),
        };
        let duration_ms = raw
            .duration_ms
            .ok_or_else(|| shape_error(endpoint, "track entry is missing duration_ms"))?;
        let explicit = raw
            .explicit
            .ok_or_else(|| shape_error(endpoint, "track entry is missing explicit"))?;

        tracks.push(Track {
            id,
            name,
            artists,
            album_name,
            album_art,
            duration_ms,
            explicit,
        });
    }
    Ok(TrackPage {
        tracks,
        total: page.total,
        limit: page.limit,
        offset: page.offset,
    })
}

fn first_image_url(images: Option<Vec<Option<RawImage>>>) -> Option<String> {
    images
        .and_then(|images| images.into_iter().next())
        .flatten()
        .map(|image| image.url)
}

fn shape_error(endpoint: &str, reason: &'static str) -> Error {
    Error::ApiShape {
        endpoint: endpoint.to_owned(),
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spotify::test_support::{ScriptedResponse, TestDir, TestServer};
    use crate::spotify::{DEFAULT_REDIRECT_URI, SpotifyClientConfig, TokenStore};

    const PLAYLISTS_FIXTURE: &str = include_str!("../../tests/fixtures/spotify_me_playlists.json");
    const TRACKS_PROBE_FIXTURE: &str =
        include_str!("../../tests/fixtures/spotify_me_tracks_probe.json");
    const TRACKS_PAGE_FIXTURE: &str =
        include_str!("../../tests/fixtures/spotify_me_tracks_page.json");
    const PLAYLIST_TRACKS_FIXTURE: &str =
        include_str!("../../tests/fixtures/spotify_playlist_tracks.json");

    const ROAD_TRIP_ID: &str = "37i9dQZF1DXcBWIGoYBM5M";
    const NO_OWNER_ID: &str = "0lAuZbFkGxFk9vQ6mQxYxZ";
    const EMPTY_ART_ID: &str = "4hH2sYq0bYp4mBv3zJk7Qp";

    fn test_config(server: &TestServer, dir: &TestDir) -> SpotifyClientConfig {
        SpotifyClientConfig {
            client_id: "client-123".to_owned(),
            redirect_uri: DEFAULT_REDIRECT_URI.to_owned(),
            token_endpoint: server.url("/token"),
            api_base_url: server.base_url().to_owned(),
            token_file: dir.path().join("tuneport").join("spotify_token.json"),
        }
    }

    async fn client_from_saved_token(server: &TestServer, dir: &TestDir) -> SpotifyClient {
        let config = test_config(server, dir);
        TokenStore::at(&config.token_file)
            .save_refresh_token("library-refresh-token")
            .await
            .unwrap();
        SpotifyClient::from_saved_token(config).await.unwrap()
    }

    fn token_response(access_token: &str) -> ScriptedResponse {
        ScriptedResponse::json(
            200,
            format!(
                r#"{{"access_token":"{access_token}","token_type":"Bearer","expires_in":3600}}"#
            ),
        )
    }

    fn expected_liked_page() -> TrackPage {
        TrackPage {
            tracks: vec![
                Track {
                    id: "3n3Ppam7vgaVa1iaRUc9Lp".to_owned(),
                    name: "Test Song".to_owned(),
                    artists: vec!["Artist A".to_owned(), "Artist B".to_owned()],
                    album_name: Some("Test Album".to_owned()),
                    album_art: Some(
                        "https://i.scdn.co/image/ab67616d0000b273album-cover".to_owned(),
                    ),
                    duration_ms: 210_000,
                    explicit: true,
                },
                Track {
                    id: "2TpxZ7JUBn3uw46aR7qd6V".to_owned(),
                    name: "Solo Song".to_owned(),
                    artists: vec!["Solo".to_owned()],
                    album_name: Some("Single".to_owned()),
                    album_art: None,
                    duration_ms: 185_000,
                    explicit: false,
                },
            ],
            total: 137,
            limit: 5,
            offset: 1,
        }
    }

    fn expected_playlist_page() -> TrackPage {
        TrackPage {
            tracks: vec![
                Track {
                    id: "4uLU6hMCjMI75M1A2tKUQC".to_owned(),
                    name: "Playlist Song One".to_owned(),
                    artists: vec!["Artist C".to_owned(), "Artist D".to_owned()],
                    album_name: Some("Playlist Album".to_owned()),
                    album_art: Some(
                        "https://i.scdn.co/image/ab67616d0000b273playlist-album-cover".to_owned(),
                    ),
                    duration_ms: 245_000,
                    explicit: false,
                },
                Track {
                    id: "1c8d5f3g7h9j2k4m6n8p0q".to_owned(),
                    name: "Playlist Song Two".to_owned(),
                    artists: vec!["Artist E".to_owned()],
                    album_name: Some("Playlist Single".to_owned()),
                    album_art: Some(
                        "https://i.scdn.co/image/ab67616d0000b273single-cover".to_owned(),
                    ),
                    duration_ms: 198_000,
                    explicit: true,
                },
            ],
            total: 3,
            limit: 100,
            offset: 0,
        }
    }

    // Parity: `SpotifyService.getCollections` in
    // `src/server/services/spotifyService.ts` and the TS test
    // "accepts playlists where owner.display_name and images are null" in
    // `src/server/services/services.test.ts`.
    #[tokio::test]
    async fn collections_page_maps_fixture_with_liked_songs_first() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            token_response("library-access-token"),
            ScriptedResponse::json(200, TRACKS_PROBE_FIXTURE),
            ScriptedResponse::json(200, PLAYLISTS_FIXTURE),
        ])
        .await;
        let client = client_from_saved_token(&server, &dir).await;

        let page = client.collections(20, 0).await.unwrap();

        assert_eq!(
            page,
            CollectionPage {
                collections: vec![
                    Collection {
                        id: LIKED_SONGS_COLLECTION_ID.to_owned(),
                        kind: CollectionKind::LikedSongs,
                        name: LIKED_SONGS_NAME.to_owned(),
                        owner: None,
                        art: None,
                        track_count: 137,
                    },
                    Collection {
                        id: ROAD_TRIP_ID.to_owned(),
                        kind: CollectionKind::Playlist,
                        name: "Road Trip".to_owned(),
                        owner: Some("Ada Listener".to_owned()),
                        art: Some(
                            "https://i.scdn.co/image/ab67616d0000b273playlist-cover".to_owned(),
                        ),
                        track_count: 42,
                    },
                    Collection {
                        id: NO_OWNER_ID.to_owned(),
                        kind: CollectionKind::Playlist,
                        name: "No Owner Name Playlist".to_owned(),
                        owner: None,
                        art: None,
                        track_count: 3,
                    },
                    Collection {
                        id: EMPTY_ART_ID.to_owned(),
                        kind: CollectionKind::Playlist,
                        name: "Empty Art Playlist".to_owned(),
                        owner: Some("Grace DJ".to_owned()),
                        art: None,
                        track_count: 0,
                    },
                ],
                total: 4,
                limit: 20,
                offset: 0,
            }
        );

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/token");
        assert_eq!(
            requests[0].form_fields(),
            vec![
                ("grant_type".into(), "refresh_token".into()),
                ("refresh_token".into(), "library-refresh-token".into()),
                ("client_id".into(), "client-123".into()),
            ]
        );
        assert_eq!(requests[1].method, "GET");
        assert_eq!(requests[1].path, "/v1/me/tracks?limit=1&offset=0");
        assert_eq!(
            requests[1].authorization.as_deref(),
            Some("Bearer library-access-token")
        );
        assert_eq!(requests[2].method, "GET");
        assert_eq!(requests[2].path, "/v1/me/playlists?limit=20&offset=0");
        assert_eq!(
            requests[2].authorization.as_deref(),
            Some("Bearer library-access-token")
        );
    }

    #[tokio::test]
    async fn collections_page_forwards_offset_and_echoes_paging_and_prepends_liked_songs() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            token_response("library-access-token"),
            ScriptedResponse::json(200, TRACKS_PROBE_FIXTURE),
            ScriptedResponse::json(
                200,
                r#"{"items":[{"id":"4hH2sYq0bYp4mBv3zJk7Qp","name":"Paged Playlist","images":[{"url":"https://i.scdn.co/image/paged-cover"}],"tracks":{"total":7},"owner":{"display_name":"Grace DJ"}}],"total":31,"limit":2,"offset":20}"#,
            ),
        ])
        .await;
        let client = client_from_saved_token(&server, &dir).await;

        let page = client.collections(2, 20).await.unwrap();

        assert_eq!(
            page,
            CollectionPage {
                collections: vec![
                    Collection {
                        id: LIKED_SONGS_COLLECTION_ID.to_owned(),
                        kind: CollectionKind::LikedSongs,
                        name: LIKED_SONGS_NAME.to_owned(),
                        owner: None,
                        art: None,
                        track_count: 137,
                    },
                    Collection {
                        id: "4hH2sYq0bYp4mBv3zJk7Qp".to_owned(),
                        kind: CollectionKind::Playlist,
                        name: "Paged Playlist".to_owned(),
                        owner: Some("Grace DJ".to_owned()),
                        art: Some("https://i.scdn.co/image/paged-cover".to_owned()),
                        track_count: 7,
                    },
                ],
                total: 32,
                limit: 2,
                offset: 20,
            }
        );
        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[1].path, "/v1/me/tracks?limit=1&offset=0");
        assert_eq!(requests[2].path, "/v1/me/playlists?limit=2&offset=20");
    }

    // Parity: `mapSpotifyTrack` tests in
    // `src/server/services/services.test.ts` ("maps a Spotify track to the
    // internal Track shape", "returns null for album image when no images
    // exist", "handles single artist", "maps explicit flag correctly").
    #[tokio::test]
    async fn liked_tracks_page_maps_fixture_and_skips_null_local_and_episode_entries() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            token_response("library-access-token"),
            ScriptedResponse::json(200, TRACKS_PAGE_FIXTURE),
        ])
        .await;
        let client = client_from_saved_token(&server, &dir).await;

        let page = client.liked_tracks(5, 1).await.unwrap();

        assert_eq!(page, expected_liked_page());
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].path, "/token");
        assert_eq!(requests[1].method, "GET");
        assert_eq!(requests[1].path, "/v1/me/tracks?limit=5&offset=1");
        assert_eq!(
            requests[1].authorization.as_deref(),
            Some("Bearer library-access-token")
        );
    }

    // Parity: `mapSpotifyTrack` / `getPlaylistTracks` in
    // `src/server/services/spotifyService.ts`; entries with a null track are
    // skipped without shifting the remaining tracks.
    #[tokio::test]
    async fn playlist_tracks_page_maps_fixture_and_skips_null_track_entries() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            token_response("library-access-token"),
            ScriptedResponse::json(200, PLAYLIST_TRACKS_FIXTURE),
        ])
        .await;
        let client = client_from_saved_token(&server, &dir).await;

        let page = client.playlist_tracks(NO_OWNER_ID, 100, 0).await.unwrap();

        assert_eq!(page, expected_playlist_page());
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].path, "/token");
        assert_eq!(requests[1].method, "GET");
        assert_eq!(
            requests[1].path,
            format!("/v1/playlists/{NO_OWNER_ID}/tracks?limit=100&offset=0")
        );
        assert_eq!(
            requests[1].authorization.as_deref(),
            Some("Bearer library-access-token")
        );
    }

    // Parity: TS `getCollectionTracks` routes `liked_songs` to Liked Songs
    // and every other id to playlist tracks.
    #[tokio::test]
    async fn collection_tracks_dispatches_liked_songs_and_playlist_ids() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            token_response("library-access-token"),
            ScriptedResponse::json(200, TRACKS_PAGE_FIXTURE),
            ScriptedResponse::json(200, PLAYLIST_TRACKS_FIXTURE),
        ])
        .await;
        let client = client_from_saved_token(&server, &dir).await;

        let liked = client
            .collection_tracks(LIKED_SONGS_COLLECTION_ID, 5, 1)
            .await
            .unwrap();
        let playlist = client.collection_tracks(NO_OWNER_ID, 100, 0).await.unwrap();

        assert_eq!(liked, expected_liked_page());
        assert_eq!(playlist, expected_playlist_page());
        let paths: Vec<String> = server
            .requests()
            .into_iter()
            .map(|request| request.path)
            .collect();
        assert_eq!(
            paths,
            vec![
                "/token".to_owned(),
                "/v1/me/tracks?limit=5&offset=1".to_owned(),
                format!("/v1/playlists/{NO_OWNER_ID}/tracks?limit=100&offset=0"),
            ]
        );
    }

    #[tokio::test]
    async fn invalid_limits_are_rejected_before_any_request() {
        let dir = TestDir::new();
        let server = TestServer::start(Vec::new()).await;
        let client = client_from_saved_token(&server, &dir).await;

        let cases: Vec<(Error, &'static str, u32, u32)> = vec![
            (
                client.collections(0, 0).await.unwrap_err(),
                "collections",
                0,
                50,
            ),
            (
                client.collections(51, 0).await.unwrap_err(),
                "collections",
                51,
                50,
            ),
            (
                client.liked_tracks(0, 0).await.unwrap_err(),
                "liked tracks",
                0,
                50,
            ),
            (
                client.liked_tracks(51, 0).await.unwrap_err(),
                "liked tracks",
                51,
                50,
            ),
            (
                client.playlist_tracks(NO_OWNER_ID, 0, 0).await.unwrap_err(),
                "playlist tracks",
                0,
                100,
            ),
            (
                client
                    .playlist_tracks(NO_OWNER_ID, 101, 0)
                    .await
                    .unwrap_err(),
                "playlist tracks",
                101,
                100,
            ),
            (
                client
                    .collection_tracks(LIKED_SONGS_COLLECTION_ID, 51, 0)
                    .await
                    .unwrap_err(),
                "liked tracks",
                51,
                50,
            ),
            (
                client
                    .collection_tracks(NO_OWNER_ID, 101, 0)
                    .await
                    .unwrap_err(),
                "playlist tracks",
                101,
                100,
            ),
        ];

        for (error, operation, limit, max) in cases {
            match &error {
                Error::InvalidLimit {
                    operation: actual_operation,
                    limit: actual_limit,
                    max: actual_max,
                } => {
                    assert_eq!(*actual_operation, operation);
                    assert_eq!(*actual_limit, limit);
                    assert_eq!(*actual_max, max);
                }
                other => panic!("unexpected error: {other:?}"),
            }
            let rendered = error.to_string();
            assert!(rendered.contains(operation), "message: {rendered}");
            assert!(rendered.contains(&max.to_string()), "message: {rendered}");
        }
        assert!(
            server.requests().is_empty(),
            "invalid limits must not trigger token refresh or API requests"
        );
    }

    #[tokio::test]
    async fn invalid_playlist_ids_are_rejected_before_any_request() {
        let dir = TestDir::new();
        let server = TestServer::start(Vec::new()).await;
        let client = client_from_saved_token(&server, &dir).await;

        for bad_id in [
            "",
            "bad/id",
            "has space",
            "../me",
            "id?limit=1",
            "id#frag",
            "id%2F",
            "pl\u{00e9}ylist",
            "id\n",
        ] {
            for error in [
                client.playlist_tracks(bad_id, 50, 0).await.unwrap_err(),
                client.collection_tracks(bad_id, 50, 0).await.unwrap_err(),
            ] {
                match &error {
                    Error::InvalidPlaylistId { id } => assert_eq!(id, bad_id),
                    other => panic!("unexpected error for {bad_id:?}: {other:?}"),
                }
                assert!(error.to_string().contains("invalid Spotify playlist id"));
            }
        }
        assert!(
            server.requests().is_empty(),
            "invalid playlist ids must not trigger token refresh or API requests"
        );
    }

    #[tokio::test]
    async fn api_error_keeps_endpoint_context_without_response_body() {
        let dir = TestDir::new();
        let expected_endpoint = format!("/v1/playlists/{NO_OWNER_ID}/tracks?limit=50&offset=0");
        let server = TestServer::start(vec![
            token_response("library-access-token"),
            ScriptedResponse::json(
                404,
                r#"{"error":{"status":404,"message":"body-secret-sentinel"}}"#,
            ),
        ])
        .await;
        let client = client_from_saved_token(&server, &dir).await;

        let error = client
            .playlist_tracks(NO_OWNER_ID, 50, 0)
            .await
            .unwrap_err();

        match &error {
            Error::ApiStatus { endpoint, status } => {
                assert_eq!(endpoint, &server.url(&expected_endpoint));
                assert_eq!(*status, 404);
            }
            other => panic!("unexpected error: {other:?}"),
        }
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains("body-secret-sentinel"));
        assert_eq!(server.requests().len(), 2);
    }

    #[tokio::test]
    async fn malformed_playlists_response_maps_to_contextual_decode_error() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            token_response("library-access-token"),
            ScriptedResponse::json(200, TRACKS_PROBE_FIXTURE),
            ScriptedResponse::json(200, r#"{"items":[],"total":1}"#),
        ])
        .await;
        let client = client_from_saved_token(&server, &dir).await;

        let error = client.collections(20, 0).await.unwrap_err();

        match &error {
            Error::ApiDecode { endpoint, .. } => {
                assert_eq!(endpoint, &server.url("/v1/me/playlists?limit=20&offset=0"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn malformed_track_entry_maps_to_contextual_shape_error_over_http() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            token_response("library-access-token"),
            ScriptedResponse::json(
                200,
                r#"{"items":[{"track":{"type":"track","id":"only-an-id"}}],"total":1,"limit":50,"offset":0}"#,
            ),
        ])
        .await;
        let client = client_from_saved_token(&server, &dir).await;

        let error = client.liked_tracks(50, 0).await.unwrap_err();

        match &error {
            Error::ApiShape { endpoint, reason } => {
                assert_eq!(endpoint, &server.url("/v1/me/tracks?limit=50&offset=0"));
                assert!(reason.contains("name"), "reason: {reason}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn reactive_refresh_on_library_401_retries_once_and_maps_page() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![
            token_response("stale-access-token"),
            ScriptedResponse::json(401, r#"{"error":{"status":401}}"#),
            token_response("fresh-access-token"),
            ScriptedResponse::json(200, TRACKS_PAGE_FIXTURE),
        ])
        .await;
        let client = client_from_saved_token(&server, &dir).await;

        let page = client.liked_tracks(5, 1).await.unwrap();

        assert_eq!(page, expected_liked_page());
        let requests = server.requests();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[0].path, "/token");
        assert_eq!(requests[1].path, "/v1/me/tracks?limit=5&offset=1");
        assert_eq!(
            requests[1].authorization.as_deref(),
            Some("Bearer stale-access-token")
        );
        assert_eq!(requests[2].path, "/token");
        assert_eq!(requests[3].path, "/v1/me/tracks?limit=5&offset=1");
        assert_eq!(
            requests[3].authorization.as_deref(),
            Some("Bearer fresh-access-token")
        );
    }

    #[tokio::test]
    async fn network_error_surfaces_as_http_error_with_endpoint_context() {
        let dir = TestDir::new();
        let server = TestServer::start(vec![token_response("library-access-token")]).await;
        let probe = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let dead_addr = probe.local_addr().unwrap();
        drop(probe);
        let mut config = test_config(&server, &dir);
        config.api_base_url = format!("http://{dead_addr}");
        TokenStore::at(&config.token_file)
            .save_refresh_token("library-refresh-token")
            .await
            .unwrap();
        let client = SpotifyClient::from_saved_token(config).await.unwrap();

        let error = client.liked_tracks(5, 1).await.unwrap_err();

        match &error {
            Error::Http { endpoint, .. } => assert_eq!(
                endpoint,
                &format!("http://{dead_addr}/v1/me/tracks?limit=5&offset=1")
            ),
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(server.requests().len(), 1);
    }

    #[test]
    fn limit_validation_accepts_one_through_max() {
        assert!(validate_limit("test", 1, 50).is_ok());
        assert!(validate_limit("test", 50, 50).is_ok());
        assert!(matches!(
            validate_limit("test", 0, 50),
            Err(Error::InvalidLimit {
                operation: "test",
                limit: 0,
                max: 50
            })
        ));
        assert!(matches!(
            validate_limit("test", 51, 50),
            Err(Error::InvalidLimit {
                operation: "test",
                limit: 51,
                max: 50
            })
        ));
    }

    #[test]
    fn malformed_track_shape_error_is_contextual_and_static_reason_only() {
        let page: RawTracksPage = serde_json::from_str(
            r#"{"items":[{"track":{"type":"track","id":"only-an-id"}}],"total":1,"limit":50,"offset":0}"#,
        )
        .unwrap();
        let endpoint = "https://api.spotify.com/v1/me/tracks?limit=50&offset=0";

        let error = map_tracks_page(page, endpoint).unwrap_err();

        match &error {
            Error::ApiShape {
                endpoint: error_endpoint,
                reason,
            } => {
                assert_eq!(error_endpoint, endpoint);
                assert!(reason.contains("name"), "reason: {reason}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(error.to_string().contains(endpoint));
    }
}
