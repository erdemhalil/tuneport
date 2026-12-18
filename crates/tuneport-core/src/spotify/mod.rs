//! Spotify Authorization Code with PKCE login machinery.

mod callback;
mod client;
mod library;
mod oauth;
mod pkce;
mod token_store;

#[cfg(test)]
pub(crate) mod test_support;

use crate::error::{Error, Result};

pub use callback::LoopbackCallback;
pub use client::{API_BASE_URL, SpotifyClient, SpotifyClientConfig};
pub use library::{MAX_LIKED_TRACKS_LIMIT, MAX_PLAYLIST_TRACKS_LIMIT, MAX_PLAYLISTS_LIMIT};
pub use oauth::{
    AUTHORIZE_ENDPOINT, DEFAULT_REDIRECT_URI, RefreshTokenParams, SCOPES, TOKEN_ENDPOINT,
    TokenExchangeOutcome, TokenExchangeParams, TokenResponse, authorization_url,
    exchange_authorization_code, refresh_access_token,
};
pub use pkce::{Pkce, generate_state};
pub use token_store::TokenStore;

/// Opens a URL in the system default browser.
pub fn open_in_browser(url: &str) -> Result<()> {
    open::that_detached(url).map_err(Error::BrowserOpen)
}
