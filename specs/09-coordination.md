# Spec: Multi-Agent Coordination

Audience: build agents and reviewer agents working in parallel on the
`rust-rewrite` branch. Read `00-charter.md` first.

## Ownership map

One owning agent per spec doc; one reviewer agent per PR (never the
owner). Claiming a doc happens in the PR title: `M3: queue + guardrails`.

| Milestone | Spec owned | May start after | Also touches |
|-----------|------------|------------------|--------------|
| M1 | `02-youtube.md` + filename part of `03-matching.md` | contract freeze (below) | `crates/tuneport-core` |
| M2 | `04-spotify.md` | contract freeze (parallel with M1) | `crates/tuneport-core` |
| M3 | `05-queue.md` | M1 merged | `crates/tuneport-core` |
| M4 | match parts of `03-matching.md` | M1 + M2 merged | `crates/tuneport-core` |
| M5 | `06-mcp.md` | M3 + M4 merged | `crates/tuneport-mcp` |
| M6 | `07-ui.md` | M2 + M3 merged (scaffold after M1) | `crates/tuneport-app` |
| M7 | `08-testing.md` cutover checklist | all merged | repo root |

Two agents never edit the same file set. When a change requires touching
another spec's files (e.g. a contract field), the change is proposed as a
spec-diff PR first — see "Spec changes".

## Contract freeze

Before M1/M2 start, `01-architecture.md`'s Contract section is frozen.
Field additions are free. Renames, removals, or semantic changes require
the owner's approval in a spec-diff PR merged before implementation
follows. If you discover the contract is wrong while implementing, stop
that part, open the spec-diff PR, and continue with unaffected work.

## Workflow

1. Branch off `rust-rewrite` (never `main`): `m<N>-<slug>`.
2. Implement the owning spec; run its unit tests + CI locally.
3. Run the milestone's network tests; paste results into the PR body.
4. Self-check against the spec's Acceptance checklist, ticking boxes in
   the PR body.
5. Open the PR against `rust-rewrite`. A reviewer agent — who has read
   the owning spec — applies `08-testing.md`'s review bar plus the
   spec's own checklist, and either requests changes with spec citations
   or approves.
6. Merge only with reviewer approval and green CI.

## Definition of done (per milestone)

- M1: `02` acceptance fully green, network evidence in the PR, seed code
  reconciled (see below), clippy clean.
- M2: `04` acceptance green, PKCE-vs-fallback decision documented.
- M3: `05` acceptance green including gate + audit + recovery tests.
- M4: `03` Part B/C vectors green; real-library auto-match evidence in
  the PR.
- M5: `06` acceptance green; a real MCP client session transcript in the
  PR (tool calls + responses).
- M6: `07` acceptance green; snapshot suite committed and reviewed.
- M7: parity table P1–P8 each mapped to a passing Rust test or a
  documented drop; TS app and Node CI removed; README rewritten for the
  desktop app; owner signs off.

## Ambiguity protocol

When a spec is ambiguous or reality contradicts it: do not guess past
it. Implement the unambiguous remainder, and post the question in the PR
("Blocked: `05` does not specify X when Y — options A/B") for the owner.
Validate-first items are the exception: they exist to be resolved
empirically, and their resolution is recorded in the PR.

## Spec changes

All of `specs/` is versioned alongside code. A spec-diff PR contains only
spec edits plus a rationale referencing what implementation revealed.
Owner approval is required for: charter decisions, the Contract section,
guardrail values, tool set, framework choice. Anything else (typos,
clarifications that don't change behavior) merges with reviewer approval.

## Existing seed code

`crates/` contains an unreviewed, partially-implemented M1 seed (written
before this spec set existed; it does not fully conform — e.g. it uses
dev-local `./libs` paths and lacks the store). The M1 agent may reuse,
rewrite, or delete it; conformance to `02-youtube.md` + `03-matching.md`
acceptance is the only standard. The seed's compile status is not a
merge requirement.
