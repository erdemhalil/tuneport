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

## CI

Keep the existing Node workflows untouched while the TS app exists.

Add `.github/workflows/rust.yml`, triggered on PRs and on pushes to
`rust-rewrite` (plus `workflow_dispatch`), path-filtered to
`crates/**`, `Cargo.*`, `.github/workflows/rust.yml`:

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace` (excludes `#[ignore]` network tests by default)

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
