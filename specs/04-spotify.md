# Spec: Spotify Client (`tuneport-core::spotify`)

Owner: the M2 agent. Read `00-charter.md` (P7, decisions 7) and
`01-architecture.md` (paths, secrets) first.

## Purpose

Authenticate the single user to Spotify and expose read-only library
browsing as the shared `Collection`/`Track` types (starting point —
reshape as useful). Replaces next-auth + `SpotifyService`.

## Scopes (read-only, parity with today)

`user-library-read playlist-read-private user-read-email user-read-private`

Nothing else. No write scopes ever.

## OAuth flow

Authorization Code with PKCE, loopback redirect:

1. App starts a one-shot listener bound to the configured loopback
   redirect URI, default `http://127.0.0.1:8765/callback` (fixed port,
   configurable via `spotify_redirect_uri`; the exact URI must be
   registered in the Spotify dashboard).
2. Open the system browser at
   `https://accounts.spotify.com/authorize?...&code_challenge_method=S256`,
   with `state` validated on return.
3. Exchange the code at `https://accounts.spotify.com/api/token` with the
   PKCE verifier.
4. Persist the refresh token to `spotify_token.json` (see architecture:
   restrictive permissions, never logged, never via MCP).
5. Access tokens are kept in memory; refreshed proactively when < 60 s of
   validity remains, and reactively on a 401 (single retry, then surface
   "re-connect Spotify" to the UI).

Client id comes from config (`spotify_client_id`); the redirect URI comes
from config (`spotify_redirect_uri`, default
`http://127.0.0.1:8765/callback`). No client secret in the PKCE flow.

**Validate-first (the M2 gate):** resolved — Spotify's token endpoint
accepted PKCE (`grant_type=authorization_code` with `code_verifier`, no
`client_secret`) with HTTP 200 for a dashboard-registered app. The
confidential-flow fallback is not needed (pre-approved but not taken).
Spotify's dashboard requires an exact registered redirect URI; an
ephemeral loopback port is not viable, so the flow uses the fixed
configured URI above.

## Library API (parity P7)

| Operation | Endpoint | Mapping |
|-----------|----------|---------|
| Collections page | `GET /v1/me/playlists?limit&offset` + a 1-item `GET /v1/me/tracks` probe for the liked count | Liked Songs virtual collection (`id="liked_songs"`, kind `LikedSongs`, name "Liked Songs") prepended, then playlists as `CollectionKind::Playlist` |
| Tracks page | liked: `GET /v1/me/tracks`; playlist: `GET /v1/playlists/{id}/tracks` | map to `Track` (see below) |
| Page size | `limit` (≤50 liked / ≤100 playlist), `offset` | return `{tracks, total, limit, offset}` shape |

Track mapping per the TS `mapSpotifyTrack`: `artists` = all artist names;
`album_name`; `album_art` = first album image; `duration_ms`; `explicit`.
Local/episode entries (null `track`) are skipped rather than crashed on.

Errors: 401 → token refresh path; 429 → honor `Retry-After`; other
non-2xx → core error with endpoint context. Network errors never take the
app down; the UI shows a retryable state.

## Acceptance (reviewer checklist)

- [ ] PKCE (or fallback) result recorded in the PR with the exact grant
      request shape used.
- [ ] Token round-trip unit tests against a local axum test server
      serving token responses (real HTTP round-trip; recorded-shape
      payloads): initial exchange, refresh, expiry-proactive refresh,
      401-reactive refresh, `state` mismatch rejection.
- [ ] Track/collection mapping tests: a saved JSON fixture of each
      endpoint's response maps to the expected shared-type values; null
      tracks skipped.
- [ ] `#[ignore]` real-auth integration test (owner runs it once per
      review cycle, agent documents expected output): list collections,
      first page of liked songs, first page of a playlist — pagination
      totals consistent.
- [ ] Refresh token file has restrictive permissions and is absent from
      logs; no secret in any MCP tool output (cross-check with
      `06-mcp.md` reviewer).
- [ ] No playlist writes, no playback, no user-profile mutation anywhere
      in the crate.

## Out of scope

Search, recommendations, audio features, playlist editing, playback
control, multiple accounts, Spotify podcast/episode handling beyond
skipping null tracks.
