//! Shared domain types used across core, MCP, UI, and persistence.
//!
//! Track and collection shapes follow `specs/01-architecture.md`'s starting
//! point with the M2 spec's mapping rules (`specs/04-spotify.md`, parity P7).

use serde::{Deserialize, Serialize};

/// The virtual collection id for Spotify's Liked Songs (parity P7).
pub const LIKED_SONGS_COLLECTION_ID: &str = "liked_songs";

/// The display name of the virtual Liked Songs collection (parity P7).
pub const LIKED_SONGS_NAME: &str = "Liked Songs";

/// A Spotify track, normalized across Liked Songs and playlists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub artists: Vec<String>,
    pub album_name: Option<String>,
    pub album_art: Option<String>,
    pub duration_ms: u64,
    pub explicit: bool,
}

/// The kind of a browsable Spotify collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionKind {
    LikedSongs,
    Playlist,
}

/// A browsable collection. Liked Songs is the virtual collection with id
/// [`LIKED_SONGS_COLLECTION_ID`] and always appears first (parity P7).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collection {
    pub id: String,
    pub kind: CollectionKind,
    pub name: String,
    pub owner: Option<String>,
    pub art: Option<String>,
    pub track_count: u64,
}

/// One page of tracks returned by a Spotify library tracks endpoint.
///
/// `total`, `limit`, and `offset` are the values Spotify reported in the
/// response; `tracks` preserves Spotify's item order after skipping entries
/// that have no playable track (null/local/episode entries).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackPage {
    pub tracks: Vec<Track>,
    pub total: u64,
    pub limit: u32,
    pub offset: u64,
}

/// One page of collections: Liked Songs prepended to a page of playlists.
///
/// `limit` and `offset` are the Spotify playlist-page values echoed by the
/// `/v1/me/playlists` response; `total` counts the virtual Liked Songs
/// collection plus all playlists (parity with the TS app).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionPage {
    pub collections: Vec<Collection>,
    pub total: u64,
    pub limit: u32,
    pub offset: u64,
}
