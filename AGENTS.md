# AGENTS.md

Environment (this machine, Windows):

- Rust is installed at `%USERPROFILE%\.cargo\bin` but is not on the
  default shell PATH — prepend it before any cargo command:
  `$env:Path = "$env:USERPROFILE\.cargo\bin;" + $env:Path`.
- No Node/npm on this machine. Nothing under `crates/` may depend on it;
  the TS app's Node usage is CI-only.
- PowerShell is the shell; `&&` separators do not parse in older sessions.

Rules:

- Work happens on the `rust-rewrite` branch (or `m<N>-<slug>` branches off
  it), never `main`. `main` holds the working Next.js app until the M7
  cutover — port its behavior, never its structure, and do not edit TS
  sources.
- Before implementing anything, read `specs/README.md`, `specs/00-charter.md`,
  `specs/01-architecture.md`, and the spec doc that owns your milestone.
  Anything not in a spec is out of scope; spec changes need owner
  approval first (see `specs/09-coordination.md`).
- Every PR: run `cargo fmt --check`, `cargo clippy --workspace --all-targets
  -- -D warnings`, `cargo test --workspace`; run your milestone's
  `#[ignore]` network tests and paste results into the PR body
  (`specs/08-testing.md`).
- Reviewers: apply the owning spec's Acceptance checklist plus the review
  bar in `specs/08-testing.md`; cite the spec, not taste.
