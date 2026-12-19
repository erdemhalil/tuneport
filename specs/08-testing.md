# Spec: Testing and Review Bar

Audience: every build agent (the rules) and every reviewer agent (the
bar). Read `00-charter.md` first.

## Test tiers

1. **Unit** — pure logic, no network, no filesystem except temp dirs.
   Fast, run on every `cargo test`. Everything in `03-matching.md` lives
   here, plus gate/state tests in `05-queue.md` against the downloader
   test double (the only sanctioned fake).
2. **Network integration** — real YouTube/Spotify traffic, marked
   `#[ignore = "..."]` with the reason in the attribute. They never run
   in CI. The owning agent runs them before milestone sign-off and
   pastes results (command + output summary) into the PR. A milestone is
   not done until its network tests are green on a real machine.
3. **UI scenes** — Rune headless `--snap`/scripted-input runs (see
   `07-ui.md`); snapshots are committed artifacts reviewed like code.
4. **OAuth round-trips** — against a local axum test server serving
   recorded-shape payloads (real HTTP, no mock objects); the one real
   Spotify login is a manual owner-run test documented per
   `04-spotify.md`.

## Parity enforcement

Parity rows (charter P1–P8) are defaults, enforced like this: a kept
behavior ships a named Rust test citing its TS source test; a replaced
behavior cites its rationale in the PR and ships its own tests. A kept
parity behavior without a corresponding test does not merge.

Known, documented parity losses (allowed): the `madeForKids` clean/
explicit signal and search view counts (charter: dropped), the Redis
1-hour TTL store (dropped), fake progress milestones (dropped).

## Toolchain and checks

The Rust equivalents of the TS toolchain, for orientation:

| TS | Rust | Notes |
|----|------|-------|
| prettier | `rustfmt` | `cargo fmt --all` (write), `cargo fmt --all -- --check` (CI) |
| eslint + tsc | `clippy` | `cargo clippy --workspace --all-targets -- -D warnings` — clippy runs the compiler, so it is also the type-check gate; there is no separate typecheck step |
| vitest | `cargo test` | plus the `#[ignore]` network tests, run manually per milestone |

`rust-toolchain.toml` pins the exact toolchain (currently 1.100.1) so
every agent and every CI run produce identical rustfmt/clippy output;
bumping it is a deliberate, reviewer-approved PR on its own. `cargo
check` is the fast inner loop while developing; clippy subsumes it at PR
time.

Supply chain, added by the M1 scaffold when the workspace exists:
`cargo-deny` as a separate CI job — `check licenses advisories`, with a
`deny.toml` whose license allowlist remains
MIT/Apache-2.0/ISC/BSD-3-Clause/Unicode-3.0. GPL-3.0 (`GPL-3.0-only`) is
allowed **only** for the `yt-dlp` crate and its mandatory companion
`media-seek` (charter decision 3; `media-seek` is a direct dependency of
`yt-dlp` 2.x from the same publisher). Two permissive transitive licenses
are allowed crate-scoped: `CDLA-Permissive-2.0` only for
`webpki-root-certs` and `Zlib` only for `zlib-rs` (both pulled in by
`yt-dlp`'s required rustls/flate2 dependency tree; owner-approved
2026-12-19). `OFL-1.1` is allowed only for `rune-text-fonts` (Rune's
bundled Inter / IBM Plex Mono font assets; crate code is MIT; OFL notices
in `THIRD_PARTY_NOTICES.md`; owner-approved 2026-12-19). Every other
license — including any other GPL crate — still fails CI instead of
slipping in. Separate job: it never slows the format/clippy/test loop.

## CI

Keep the existing Node workflows untouched while the TS app exists.

Add `.github/workflows/rust.yml`, triggered on PRs and on pushes to
`rust-rewrite` (plus `workflow_dispatch`), path-filtered to
`crates/**`, `Cargo.*`, `rust-toolchain.toml`, `deny.toml`,
`.github/workflows/rust.yml`:

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace` (excludes `#[ignore]` network tests by default)
- `cargo deny --workspace check licenses advisories` — separate job (see
  Toolchain and checks above), so it never slows the loop

Windows runner (`windows-latest`) — the product is a Windows-first
desktop app and the owner's machine is Windows; Linux/macOS builds are
nice-to-have jobs allowed to be non-blocking, but must not be silently
absent from the matrix.

The ignored network tests get a separate `workflow_dispatch`-only job
that is expected to be run manually before releases, never required for
merge.

## The review bar (applies to every PR)

1. **Scope**: the diff serves the owning spec's intent. Shape, API, and
   crate choices belong to the implementer; guardrail or
   charter-decision changes need the owner first.
2. **Spec truth**: reviewer reads the owning spec doc before the diff —
   it defines the intent and the acceptance bar. For the UI spec, the
   taste bar in `07-ui.md` *is* part of the doc.
3. **Charter invariants**, each verifiable by reading code or tests:
   - downloads only through `Queue::propose`, only into `music_dir`
   - approvals reachable only from the UI
   - no secrets in logs, MCP output, or error strings
   - no fabricated progress
   - no new runtime languages, no Node dependency anywhere in `crates/`
4. **Parity**: new tests that touch parity behavior cite their TS
   source test.
5. **Real-behavior evidence**: network tests' recorded results in the
   PR for the milestone being closed.
6. **No speculative surface**: new public functions need a spec home;
   "might be useful later" is merge-blocking.
7. **Clippy/fmt/tests green** in CI; snapshot diffs explained in the PR
   body.
