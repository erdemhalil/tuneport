# Spec: MCP Server (`tuneport-mcp`)

Owner: the M5 agent. This crate is the **agent interface** — the "AI-first"
promise of the rewrite. It rides on the same core the UI uses; it adds no
logic of its own. Read `00-charter.md` (decisions 5, 8), `01-architecture.md`,
and `05-queue.md` before designing anything.

## Transport

Served by the app process (must be running) on `127.0.0.1:{mcp_port}/mcp`
using the `rmcp` crate's streamable-HTTP server support. The port is
auto-assigned on first run and persisted to config. Bind loopback only;
no auth token in v1 (single-user machine; binding is the boundary).

**Validate-first (start of M5):** confirm rmcp's streamable-HTTP server
works against a real MCP client (OpenCode or the rmcp client example).
If immature, the pre-approved fallback is a `tuneport mcp` stdio
subcommand that proxies to the app over a private localhost channel —
choose, implement, and document which path shipped in the M5 PR.

Discovery: the app writes a ready-to-paste client config (endpoint URL)
into Settings and the README at cutover.

## Tools (starting set — evolve freely with PR rationale; the
guardrail notes below are the fixed part)

| Tool | Input | Output | Writes? |
|------|-------|--------|---------|
| `get_limits` | — | `{music_dir, max_auto_batch, hourly_download_cap, confidence_floor, concurrent_downloads, queue_depth}` | no |
| `list_collections` | — | `[Collection]` (liked songs first) | no |
| `list_tracks` | `{collection_id, limit ≤ 50, offset ≥ 0}` | `{tracks: [Track], total}` | no |
| `match_track` | `{track: {name, artists, duration_ms}, limit ≤ 15}` | `[MatchCandidate]` ranked, confidence set, explicit/clean flags | no |
| `search_youtube` | `{query, limit ≤ 15}` | `[MatchCandidate]`, confidence unset | no |
| `queue_downloads` | `{items: [ProposedItem], note?}` | `{outcomes: [ProposalOutcome]}` — see `05-queue.md` | **only write path** |
| `job_status` | `{job_ids: [string]}` or `{all: true}` | `[DownloadJob]` | no |

Design notes:

- `queue_downloads` is a thin wrapper over `Queue::propose` with
  `initiator = Agent`. All gates of `05-queue.md` apply unchanged: an
  agent batch of 6 lands entirely in `PendingApproval`, exactly like a
  human batch of 6 would. The tool response tells the agent *why*
  (`BatchOverLimit` etc.), so it can explain the approval step to the
  user. Agents cannot approve; only the UI can.
- `confidence` on ProposedItem is advisory metadata recorded in the audit
  log. The floor gate trusts it (it comes from `match_track`'s own
  scoring, which the agent got from us), but the **batch-limit gate is
  the hard one** — a hostile client is out of scope (loopback, user
  configured), an honest one is well-instrumented.
- `get_limits` exists so a well-behaved agent can self-throttle and tell
  the user where files land before queuing.
- Every tool result embeds the job/candidate ids the UI also shows, so
  "I queued X" is verifiable by the human in the Jobs panel.
- Errors: core errors render as MCP tool errors with the human-readable
  message and the operation context; MCP-protocol-level failures surface
  in the app log. Nothing about Spotify tokens, config secrets, or
  filesystem paths outside the music dir is ever returned.

Tool descriptions matter: each must state its side effects (or absence),
the limits that apply, and that approvals are human-only. Write them for
an agent audience — they are the API documentation.

## Acceptance (reviewer checklist)

- [ ] Validate-first result recorded (rmcp HTTP vs stdio fallback choice
      + why) in the M5 PR.
- [ ] Contract test: an rmcp (or other real) MCP client against the
      served endpoint calls every tool; each response matches the
      schemas above.
- [ ] Gate interplay test: `queue_downloads` with 6 items → all
      `PendingApproval`, `audit` rows say `Agent`, UI Jobs panel shows
      them pending (manual check documented in PR).
- [ ] `get_limits` reflects config changes without restart-of-server
      (reads live config).
- [ ] No `approve`/`reject` tool exists; grep the crate's tool registry
      in the PR diff.
- [ ] Search/match results through MCP are identical to the UI's for
      the same inputs (shared core — verified once, in the PR notes).
- [ ] Loopback-only binding asserted in a test.

## Out of scope

Resources/prompts (tools only in v1); MCP-side retries; multi-tenant
auth; streaming progress notifications (job_status polling is enough);
any tool that touches the filesystem, config, or approvals.
