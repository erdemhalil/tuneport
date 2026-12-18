# Spec: Multi-Agent Coordination

Audience: build agents and reviewer agents working in parallel on the
`rust-rewrite` branch. Read `00-charter.md` first.

## Ownership map

One owning agent per spec doc; one reviewer agent per PR (never the
owner). Claiming a doc happens in the PR title: `M3: queue + guardrails`.

| Milestone | Spec owned | May start after | Also touches |
|-----------|------------|------------------|--------------|
| M1 | `02-youtube.md` + filename part of `03-matching.md` | nothing — start now | `crates/tuneport-core` |
| M2 | `04-spotify.md` | nothing — parallel with M1 | `crates/tuneport-core` |
| M3 | `05-queue.md` | M1 merged | `crates/tuneport-core` |
| M4 | match parts of `03-matching.md` | M1 + M2 merged | `crates/tuneport-core` |
| M5 | `06-mcp.md` | M3 + M4 merged | `crates/tuneport-mcp` |
| M6 | `07-ui.md` | M2 + M3 merged (scaffold after M1) | `crates/tuneport-app` |
| M7 | `08-testing.md` cutover checklist | all merged | repo root |

Two agents never edit the same file set. When your change forces another
crate's shapes to move (e.g. a shared type), describe it in the PR body
so the owning agent can follow — see "Spec changes".

## Shared shapes (no freeze)

`01-architecture.md`'s types are a starting point, not a contract: any
agent may reshape, add, or drop them. What replaces the freeze:

1. **Cross-crate consistency** — core, MCP, UI, and DB schema agree on
   whatever shapes exist; reviewers check this, not the doc's shapes.
2. **PR transparency** — shape changes that cross your crate's boundary
   are described in the PR body so the next agent isn't surprised.
3. **Guardrails don't bend** — `05-queue.md`'s gate semantics and
   `06-mcp.md`'s approval-exclusion stay exactly as specified.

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

- M1: `02` + filename-part acceptance fully green, network evidence in
  the PR, clippy clean.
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

`specs/` is versioned alongside code and the docs are living:
implementation is expected to find better shapes, and improving a doc
in the same PR as the code it governs is normal (rationale included).
Owner approval is required only for: charter decisions, guardrail values
in `05-queue.md`, the approval-exclusion rule in `06-mcp.md`, and the
framework choice in `07-ui.md`. Everything else — types, APIs, screens,
tool shapes, crate choices — merges with reviewer approval.

