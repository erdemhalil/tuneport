//! Spotify Authorization Code with PKCE login machinery.

mod callback;
mod oauth;
mod pkce;

use crate::error::{Error, Result};

pub use callback::LoopbackCallback;
pub use oauth::{
    AUTHORIZE_ENDPOINT, DEFAULT_REDIRECT_URI, SCOPES, TOKEN_ENDPOINT, TokenExchangeOutcome,
    TokenExchangeParams, TokenResponse, authorization_url, exchange_authorization_code,
};
pub use pkce::{Pkce, generate_state};

/// Opens a URL in the system default browser.
pub fn open_in_browser(url: &str) -> Result<()> {
    open::that_detached(url).map_err(Error::BrowserOpen)
}
