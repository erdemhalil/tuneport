# AGENTS.md

Environment (this machine, Windows):

- Rust is installed at `%USERPROFILE%\.cargo\bin` but is not on the
  default shell PATH — prepend it before any cargo command:
  `$env:Path = "$env:USERPROFILE\.cargo\bin;" + $env:Path`.
- No Node/npm on this machine or in this repo. Nothing under `crates/` may
  depend on Node; the legacy TS app was retired at the M7 cutover (history
  lives in `specs/` and `PARITY.md`).
- PowerShell is the shell; `&&` separators do not parse in older sessions.

Rules:

- Work happens on the `rust-rewrite` branch (or `m<N>-<slug>` branches off
  it), never `main`. The Rust workspace is now the only app in this tree.
- Before implementing anything, read `specs/README.md`, `specs/00-charter.md`,
  `specs/01-architecture.md`, and the spec doc that owns your milestone.
  Specs give intent, guardrails, and acceptance criteria — the shapes
  (types, modules, screens, crate picks) are yours to design; note
  deviations in the PR. Owner approval is only for charter decisions and
  guardrails (see `specs/09-coordination.md`).
- Toolchain is pinned by `rust-toolchain.toml` — rustup resolves it
  automatically; bump it only in its own deliberate PR.
- Formatting/linting: `rustfmt` is the formatter; `clippy` is the linter
  **and** the type-check gate (clippy runs the compiler, no separate
  typecheck step exists); `cargo check` is your fast inner loop while
  coding. Format with `cargo fmt --all` before every PR; `cargo clippy
  --fix` is fine when it keeps the diff readable.
- Every PR: `cargo fmt --all -- --check`, `cargo clippy --workspace
  --all-targets -- -D warnings`, `cargo test --workspace` all green; run
  your milestone's `#[ignore]` network tests and paste results into the
  PR body (`specs/08-testing.md`).
- Reviewers: apply the owning spec's Acceptance checklist plus the review
  bar in `specs/08-testing.md`; cite the spec — and for the UI, the taste
  bar in `specs/07-ui.md`.
