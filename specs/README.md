# Tuneport Specs

Specs for the Rust rewrite of Tuneport. Build agents: read `00-charter.md`
and `01-architecture.md` in full, your owning spec in full, and reach the
rest only when your work touches it.

| Read | When |
|------|------|
| `00-charter.md` | always — product, preserve/drop/add, locked decisions, milestones |
| `01-architecture.md` | always — workspace, shared starting-point types, cross-cutting rules |
| `02-youtube.md` | you own M1 or touch the YouTube client |
| `03-matching.md` | you own M1's filename port or M4's matching/auto-match |
| `04-spotify.md` | you own M2 or touch the Spotify client |
| `05-queue.md` | you own M3, or your change queues downloads — guardrails live here |
| `06-mcp.md` | you own M5 or touch the agent interface |
| `07-ui.md` | you own M6 or touch the desktop UI |
| `08-testing.md` | every PR author (rules) and every reviewer (the bar) |
| `09-coordination.md` | before starting any milestone — ownership, PR workflow, DoD |

Vocabulary used across the docs:

- **parity** — the TS app's behavior as the default: kept behaviors
  cite their TS source test, replaced ones carry rationale in the PR.
- **shared shapes** — the starting-point types in `01-architecture.md`;
  reshape freely, keep core/MCP/UI/schema consistent.
- **guardrail** — a safety rule in `05-queue.md` that reviewers verify
  in code and tests.
- **validate-first** — an assumption to resolve empirically before
  building on it; record the result in your PR.
- **spec-locked** — a decision only the product owner may change.
