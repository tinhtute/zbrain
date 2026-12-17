# zbrain Trusted Agent Gateway Spec

**Status:** shipped implementation contract · **Created:** 2026-08-13 ·
**Authority:** amended `trusted-memory-spec.md` and the owner-approved
`references/zbrain-knowledge-architecture-brainstorm.md`

## Outcome

Expose zbrain's existing trusted-memory runtime to Codex/Claude through a local
stdio MCP gateway while keeping canonical Markdown and immutable evidence as the
only trust inputs. Agents can capture evidence, create drafts, ask trusted
memory, inspect health, and request a lifecycle challenge. Only a local owner
ceremony can grant approve, supersede, or revoke.

The delivered command surface includes `zbrain mcp serve`,
`zbrain approval show <challenge-id>`, `zbrain approval grant <challenge-id>`,
and `zbrain view`. The gateway is local stdio, the approval ceremony is local
TTY input, and the viewer is local loopback; none is a remote service.

## Non-negotiable invariants

- No LLM, completion, provider SDK, API key, network fetch, remote bind, or
  background daemon in zbrain core.
- Workspace resolver and runtime locks are reused by every surface.
- MCP evidence resource JSON is `{schema_version, trust: "untrusted_evidence", evidence, untrusted_evidence: {raw_content}}`; nested raw bytes are never answer material and never a top-level `raw_content` field.
- Drafts are promotion candidates and are excluded from trusted claims.
- Canonical mutations dirty the derived index and never auto-reindex.
- Challenge action digests bind workspace, operation, claim ID, canonical draft
  digest, superseded IDs, prior verification digest, and revoke reason.
- Challenge lifetime is 15 minutes from `prepare`; `prepare` emits no token and
  persists no token material. The local owner `grant` ceremony issues the
  plaintext token, starts its 5-minute lifetime (capped by challenge expiry),
  records approval without consuming it, and persists only its SHA-256. The
  token is atomically one-time consumed by `apply`.

## MCP surface

Transport is `zbrain mcp serve` over stdio. stdout is protocol-only; diagnostics
go to stderr.

Protocol revisions (SDK `github.com/modelcontextprotocol/go-sdk` v1.7.x):
legacy clients negotiate `2025-06-18` … `2025-11-25` through the `initialize`
handshake; stateless-era clients use `server/discover` plus per-request
`_meta.io.modelcontextprotocol/{protocolVersion,clientCapabilities}` at
`2026-07-28`. The gateway does not advertise the Tasks extension, MRTR
input-required results, or `subscriptions/listen`; the owner lifecycle
ceremony stays CLI-only by design. Tool input that fails generated-schema
validation fails closed as a tool-level `isError` result; oversized inputs
and unknown tools map to `-32602`; server faults map to `-32603`.

The current gateway exposes exactly these tools:

1. `workspace_current`
2. `memory_ask`
3. `memory_status`
4. `memory_reindex`
5. `evidence_capture`
6. `claim_draft`
7. `claim_lifecycle` with `prepare|apply`
8. `campaign_begin`
9. `campaign_next` (also serves as the campaign status read)
10. `campaign_submit_draft`
11. `ontology_status`
12. `ontology_begin`
13. `ontology_next`
14. `ontology_submit`
15. `ontology_diff`
16. `ontology_query`

Campaign tools let a host agent author claim drafts at scale through a
resumable run file (`workspaces/<workspace>/campaigns/<run-id>.json`). Every
campaign-submitted draft is `status: draft` and visible only as a
`promotion_candidate`; no campaign path can approve, and a malformed run file
is a hard error, never a silent reset. A `prepare` may bind one challenge to
an ordered list of draft digests; the owner confirms or explicitly skips each
item in a single `approval grant` TTY session, one token is issued when at
least one item is granted, and `apply` reports a per-item
applied/skipped/failed result with whole-batch fail-closed token and expiry
semantics.

Ontology tools let a host agent inspect registry health, checkpoint verified
approved claims into bounded discovery batches, submit a structured proposal,
read its deterministic preview, and inspect bounded advisory subject links. Proposal staging is workspace-local runtime
metadata only: it never edits trusted claims, `ontology/subjects.yaml`, or the
derived index. Owner review, approval, application and rollback remain CLI-only
(`zbrain ontology proposal …`); no MCP tool can approve or apply an ontology
proposal. `ontology_query` accepts a subject slug, alias, or normalized subject query
with optional `max_depth`/`max_fanout`; both bounds are clamped server-side.
It returns explicit advisory subject/edge matches plus only the identity
metadata of revalidated trusted supporting claims. Unknown subjects return
empty matches, cyclic registries terminate through visited-set/depth limits,
and no mutation, approval, application, or cross-workspace fallback is exposed.

Discovery cursors and proposal source references are bound to the
originating workspace and checkpointed batch, and successful MCP frames remain
single-line JSON-RPC objects on stdio.

Resources are read-only:

- `zbrain://workspace/{workspace}/claim/{id}`
- `zbrain://workspace/{workspace}/evidence/{id}`

`memory_reindex` and `memory_ask` accept an explicit `embedding: true` opt-in;
the default is `false`. `memory_ask` also accepts `ontology: true` for bounded
advisory subject-graph expansion; ontology edges never become trusted evidence
and expanded candidates are revalidated through trusted claim retrieval. The opt-in uses the local loopback embedding sidecar
and merges vector and lexical retrieval. A missing or empty sidecar falls back
to lexical retrieval, with no network call and no change to trust validation.

The MCP layer maps domain failures to `isError`, schema-invalid or oversized
tool input to a fail-closed `isError` result (oversized inputs and unknown
tools to `-32602`), and genuine server failures to `-32603`. It does not
expose grant, approval UI, or mutation HTTP endpoints.

## Owner-pinned lifecycle

`claim_lifecycle prepare` returns only a challenge ID, action summary, and
SHA-256 action digest; it never returns a token. The owner runs `zbrain approval
show <challenge-id>` and `zbrain approval grant <challenge-id>`, confirms a
digest suffix in an interactive TTY, and receives the newly issued one-time
token to give to the agent. The grant record is signed with the owner key
(ADR 0002 amendment), so `apply` needs the key and rejects a grant it did not
sign. `apply` validates the challenge, grant signature, token hash, both
expiries, workspace, action digest, and current canonical draft under the
workspace lock before consuming the token and applying the transition.

The challenge expires 15 minutes after `prepare`; `grant` issues the token and
starts its independent 5-minute lifetime, capped by the challenge expiry. Grant
records owner approval without consuming the token, and `apply` is the sole
atomic consumer. A consumed token cannot be replayed.
Expired challenges or tokens, a different workspace/operation/claim, a changed
canonical draft or bound digest, and any stale state fail closed before a
transition is applied. The caller must prepare a new challenge after such a
failure.

The existing CLI approval path remains compatible and does not require an MCP
challenge. MCP lifecycle writes record `verified.by: owner:mcp` plus transition
authorization metadata containing challenge ID, method, and MCP client.

## Evidence spans

`EvidenceSpan` coordinates are 1-based and inclusive over exact raw UTF-8 bytes.
No CRLF normalization is allowed. The span digest binds the evidence snapshot
digest, `start-end`, and exact bytes. Approval and rebuild reject missing,
moved, out-of-range, binary, or digest-mismatched spans. Existing claims with
only `evidence_ids` render and digest as before.

## Diagnostics and viewer

`status` is machine-readable and includes claim/evidence counts, index state,
pending approvals, embedding coverage, and exact recovery action. `doctor` is
read-only, returns exit 0 for healthy, 2 for domain findings, and 1 for usage or
internal failures; embedding probes require an explicit flag.

CLI retrieval remains lexical by default. `zbrain ask --embed` is an explicit
opt-in to local hybrid retrieval; `zbrain reindex --embed` builds its local
sidecar. `zbrain ask --ontology` is a separate opt-in to bounded advisory
subject-graph expansion. The MCP `embedding: true` fields provide the same opt-in. Missing or
empty vectors always fall back to lexical retrieval.

`view` binds only loopback (`127.0.0.1`), serves embedded HTML/CSS/JS, escapes
Markdown and raw evidence, sends the strict CSP
`default-src 'self'; script-src 'none'; object-src 'none'` and
`X-Content-Type-Options: nosniff`, has no CORS headers, and returns 405 for
every method other than `GET` and `HEAD`. It accepts only `Host: 127.0.0.1:<port>`
or `localhost:<port>` for its bound port (missing `Host` is `400`; any other or
repeated `Host` is `421`). It uses
the same runtime services as CLI/MCP and exposes no mutation endpoint.

The graph page (`/w/<name>/graph`) is the one exception to `script-src 'none'`.
Its policy is `script-src 'sha256-<hash>'`, where the hash is that of the single
embedded script `/graph.js`, and its `<script>` tag carries the same value in
`integrity`. No inline script, event handler, `eval`, remote script or
workspace-provided script can run. Without the script the page is a plain list
of the same claims, sources and relations.

The viewer trusts no more than `ask` does:

- The workspaces are fixed at launch: the default one, or exactly those named
  with `--workspace`. Every other name, existing or not, gets the same `404`.
- Claim pages, lists, the graph and the API hold only approved claims that pass
  digest, signature, evidence, support and termination checks and have not
  expired. Files that fail, or that cannot be parsed, are counted on the pages
  and in the `X-Zbrain-Failed-Files` header of `/api/claims`, never shown.
- Drafts are only on `/w/<name>/drafts`, marked as not approved. The API has no
  drafts.
- Evidence is served only when a claim shown to the reader cites it and its
  snapshot matches its digest.
- Search needs a fresh index. With a missing, stale or broken one it is off and
  the page names the `reindex` command; browsing reads the verified files and
  still works. A search without a match is not recorded in the gap ledger.
- A workspace that cannot be read is a `500` that points to `zbrain doctor`,
  not an empty list.
- Ontology navigation is separate from the evidence graph: `/w/<name>/ontology`
  is the subject directory, `/w/<name>/ontology/graph` shows directional
  advisory `part_of`/`depends_on` edges plus links only to visible verified
  claims, and `/w/<name>/ontology/proposals` shows redacted proposal metadata,
  semantic diffs, current validation conflicts, status transitions and digests.
  Proposal review has no mutation controls and never renders revision byte
  payloads, trusted claim bodies, evidence content or another workspace's
  proposal.

## Delivered implementation order

The shipped implementation landed in this order:

1. diagnostics and span validation;
2. stdio MCP gateway;
3. owner-pinned challenge lifecycle;
4. optional hybrid retrieval;
5. read-only viewer.

The release gate for every surface is `cargo test --workspace`,
`cargo clippy --workspace --all-targets -- -D warnings`,
`cargo fmt --all -- --check`, `make build`, `make smoke`, `git diff --check`, and
`cargo build --release`.
