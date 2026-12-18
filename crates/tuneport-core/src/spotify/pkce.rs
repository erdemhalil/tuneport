use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

const RANDOM_BYTES: usize = 32;

/// A PKCE S256 verifier and its derived code challenge.
pub struct Pkce {
    verifier: String,
    challenge: String,
}

impl Pkce {
    /// Generates a fresh 43-character verifier and its S256 challenge.
    pub fn generate() -> Result<Self> {
        let verifier = random_url_safe_token()?;
        let challenge = s256_challenge(&verifier);
        tracing::debug!(
            verifier_len = verifier.len(),
            challenge_len = challenge.len(),
            "generated PKCE S256 pair"
        );
        Ok(Self {
            verifier,
            challenge,
        })
    }

    /// The secret code verifier, sent only to the token endpoint.
    pub fn verifier(&self) -> &str {
        &self.verifier
    }

    /// The code challenge, sent to the authorize endpoint.
    pub fn challenge(&self) -> &str {
        &self.challenge
    }
}

impl fmt::Debug for Pkce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pkce")
            .field("verifier_len", &self.verifier.len())
            .field("challenge", &self.challenge)
            .finish()
    }
}

/// Generates a random OAuth `state` value (43 URL-safe characters).
pub fn generate_state() -> Result<String> {
    random_url_safe_token()
}

fn random_url_safe_token() -> Result<String> {
    let mut bytes = [0u8; RANDOM_BYTES];
    getrandom::fill(&mut bytes).map_err(|error| Error::Random(error.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn s256_matches_rfc7636_appendix_b_vector() {
        assert_eq!(
            s256_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn generated_verifier_is_rfc7636_charset_and_length() {
        let mut seen = HashSet::new();
        for _ in 0..16 {
            let pkce = Pkce::generate().unwrap();
            let verifier = pkce.verifier();
            assert!((43..=128).contains(&verifier.len()));
            assert!(
                verifier
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~'))
            );
            assert_eq!(pkce.challenge(), s256_challenge(verifier));
            assert_eq!(pkce.challenge().len(), 43);
            assert!(seen.insert(verifier.to_owned()));
        }
    }

    #[test]
    fn generated_state_is_url_safe_and_unique() {
        let first = generate_state().unwrap();
        let second = generate_state().unwrap();
        assert_eq!(first.len(), 43);
        assert!(
            first
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        );
        assert_ne!(first, second);
    }

    #[test]
    fn pkce_debug_redacts_verifier() {
        let pkce = Pkce::generate().unwrap();
        let debug = format!("{pkce:?}");
        assert!(!debug.contains(pkce.verifier()));
        assert!(debug.contains("verifier_len"));
        assert!(debug.contains(pkce.challenge()));
    }
}
