# zbrain

[![CI](https://github.com/tinhtute/zbrain/actions/workflows/test.yml/badge.svg)](https://github.com/tinhtute/zbrain/actions/workflows/test.yml)
[![Release](https://img.shields.io/github/v/release/tinhtute/zbrain)](https://github.com/tinhtute/zbrain/releases/latest)

**Local project memory for Codex, Claude Code and other MCP clients.**
Approve a deployment decision once. In a new session, Codex can retrieve
the decision and its sources from the same workspace you use with Claude Code.
Use a separate workspace for each project. Drafts stay out of trusted answers,
and conflicting matches block the answer.

[Quick start](#quick-start) · [Documentation](https://tinhtute.github.io/zbrain/) ·
[Connect Codex](#connect-codex) · [MCP guide](https://tinhtute.github.io/zbrain/docs/mcp.html) ·
[Releases](https://github.com/tinhtute/zbrain/releases)

The Rust CLI stores claims as Markdown, keeps immutable evidence snapshots
and builds a disposable SQLite FTS5 index. It runs without an LLM.

[MIT license](LICENSE) · [Contributing](CONTRIBUTING.md) ·
[Changelog](CHANGELOG.md)

## Quick start

**Linux x86_64** · Download the [0.10.0 release](https://github.com/tinhtute/zbrain/releases/tag/v0.10.0)
and verify the binary before running it. Run these commands in one shell.

```bash
bin_dir=$(mktemp -d)
curl -fL https://github.com/tinhtute/zbrain/releases/download/v0.10.0/zbrain-linux-x86_64 -o "$bin_dir/zbrain" &&
  echo "dc7ec1ccf26dbe8e9c613739ea910645e4bb8c2f1f44fbd63b4de37c19019565  $bin_dir/zbrain" | sha256sum -c - &&
  chmod +x "$bin_dir/zbrain" &&
  export PATH="$bin_dir:$PATH"
```

**From source** · With Git and stable Rust installed, build from the checkout.
SQLite FTS5 is bundled. Make sure Cargo’s bin directory is on your PATH.

```bash
git clone https://github.com/tinhtute/zbrain.git
cd zbrain
cargo install --locked --path crates/zbrain
```

**Try a query** · After either installation, use a fresh shell session with
the binary on your PATH, or continue in the same shell for the Linux download.
The two temporary directories isolate the demo workspace and owner key.
Close the shell to return to your normal configuration.

```bash
export ZBRAIN_HOME="$(mktemp -d)"
export XDG_CONFIG_HOME="$(mktemp -d)"
zbrain setup
zbrain key init
zbrain workspace create demo
zbrain reindex
zbrain ask deployment
```

The empty workspace returns this JSON excerpt.

```json
{
  "status": "gap",
  "query": "deployment",
  "scopes": { "primary": "demo", "includes": [] },
  "claims": null
}
```

A gap means no approved claim matched. Follow the [local walkthrough](#local-usage)
to approve a claim and query it.

## Connect Codex

For a lasting setup, install `zbrain` on your PATH and initialize your regular
workspace and index first. The quick start above uses temporary directories.

```bash
codex mcp add zbrain -- zbrain mcp serve
codex mcp get zbrain
```

This registers a local stdio server in Codex. If you use custom directories,
[pass them to the server](https://tinhtute.github.io/zbrain/docs/mcp.html#codex).
Start a new Codex session and try this prompt.

> Use zbrain’s `workspace_current` to check the project. If it’s the right
> workspace, call `memory_ask` with `{"query":"deployment"}`. Cite the approved
> decision and its sources. If the result is `gap` or `blocked`, tell me why
> before suggesting any changes.

For Claude Code or another stdio MCP client, launch `zbrain` with arguments
`["mcp", "serve"]` using the same runtime, key configuration and workspace.
The clients share approved project knowledge without exchanging chat history.
An optional workspace ontology helps agents find related subjects.
Subject links alone never count as evidence.

## Features

- Workspace-isolated memory rooted at `~/.zbrain/` or `ZBRAIN_HOME`.
- OKF-style claim concepts in the `axioms`, `mental-models`, `projects`, and
  `decisions` tiers.
- Explicit claim lifecycle: `draft -> approved -> superseded|revoked`.
- Immutable local evidence snapshots with origin, capture time, media type,
  byte length, and SHA-256 metadata.
- Rebuildable per-workspace SQLite FTS5 lexical indexes.
- Fail-closed trusted retrieval with visible `ready`, `gap`, and `blocked`
  outcomes.
- `status` and `doctor` diagnostics for index and embedding configuration.
- Optional local hybrid retrieval through `ask --embed`; lexical retrieval remains the default and fallback.
- A stdio MCP gateway via `zbrain mcp serve`, with an owner-pinned approval ceremony.
- A loopback-only read-only viewer via `zbrain view`.
- Embedded runtime assets extracted by `zbrain setup`.

## Architecture

The CLI keeps argument parsing and output at the edge. Durable behavior lives
in `crates/zbrain/src/`; Markdown and evidence are canonical, while SQLite is a
derived cache that can be discarded and rebuilt.

![zbrain architecture overview](docs/diagrams/architecture-overview.png)

*Architecture overview: the CLI and MCP gateway surfaces, the runtime's write
and read paths, and what lives on disk (owner key, canonical workspace,
disposable index). Source: `docs/diagrams/architecture-overview.tldraw`.*

![zbrain trust and data flow](docs/diagrams/trust-data-flow.png)

*Trust flow: evidence capture, claim approval, rebuild validation, and trusted
query outcomes.*

### Trust and data flow

1. `evidence add` copies an already-local file into an immutable evidence
   snapshot and records its metadata.
2. `claim draft` writes an OKF claim candidate. The claim body is read from
   stdin; drafts are never trusted answer material.
3. `claim approve` runs the owner ceremony: the owner confirms the last 16
   hex characters of the action digest in an interactive TTY, and the claim
   basis and referenced evidence or supporting claims are validated before
   `verified.at`, `verified.by`, and `verified.digest` are recorded. The
   ceremony then signs the verified block with the owner key (`zbrain key
   init`, once per account); an approved claim without a valid signature is
   never trusted.
4. `reindex` scans canonical Markdown and evidence, validates trust inputs, and
   publishes a clean or rejected disposable index without rewriting canonical
   files.
5. `ask` checks index freshness and the returned claim's canonical binding and
   trust dependencies before returning JSON. Conflicts produce `blocked`; no
   matching approved claim produces `gap`.

### Shipped gateway and viewer

The shipped binary is standalone and Rust-native. It now includes the local
integration surfaces described in [`docs/trusted-agent-gateway-spec.md`](docs/trusted-agent-gateway-spec.md):

- `zbrain mcp serve` runs the trusted-agent gateway over stdio. Protocol frames
  stay on stdout and diagnostics stay on stderr. It speaks the MCP protocol
  revisions `2025-06-18` and `2025-11-25` via the legacy handshake (older
  revisions negotiate to `2025-11-25`) and the
  stateless `2026-07-28` revision (`server/discover`, per-request `_meta`);
  tasks/MRTR/subscriptions extensions are not advertised.
- `zbrain approval show <challenge-id>` and `zbrain approval grant <challenge-id>`
  provide the local owner ceremony for lifecycle actions. The agent receives a
  one-time grant token; the gateway, not an HTTP endpoint, applies the mutation.
  `zbrain claim approve` runs the same ceremony in one step: it binds the
  challenge, walks the owner confirmation, and applies it.
- `zbrain view` serves a read-only embedded viewer on `127.0.0.1` only: browse
  and search approved claims, read the sources they cite, and explore their
  recorded relations as a graph. Advisory ontology navigation stays separate
  under `/w/<name>/ontology`, `/ontology/graph` and `/ontology/proposals`;
  those pages are read-only and never expose approval or application controls.
  It shows the default workspace, or exactly those named with `--workspace`.
- `zbrain key init` creates the owner approval key (ADR 0002) at
  `$XDG_CONFIG_HOME/zbrain-keys` (fallback `~/.config/zbrain-keys`): directory
  `0700`, files `0600`, refusing symlinks, a path inside `ZBRAIN_HOME`, looser
  modes, and an existing key. `zbrain key init --recover` is the loss path:
  it prints the new key id, writes the key only when the owner types that id,
  and retires the previous keys so their claims keep verifying. When approved
  claims already exist, `key init` lists them per workspace (id, title,
  approval time, digest), asks for each batch digest suffix, honors
  `--exclude` (only `key init` takes it), and signs the confirmed claims
  before it commits the key; run `zbrain upgrade` before it. An approved claim
  without a valid signature stays untrusted; the owner supersedes or revokes it.
- `zbrain upgrade [--workspace <name>]` brings a workspace to the current trust
  format: it converts legacy claim files to OKF, then upgrades claims with a
  valid pre-release v1 signature to the workspace-bound v2 signature in one TTY
  batch, then lists every approved claim that still has no valid signature with
  the `claim supersede` and `claim revoke` commands that retire it. It never
  signs a legacy claim. JSON output nests the migration summary under
  `migration`.

All three surfaces reuse workspace boundaries and fail-closed trust validation;
canonical Markdown and immutable evidence remain the trust inputs.

## Repository structure

```text
crates/zbrain/src/main.rs   CLI binary entrypoint
crates/zbrain/src/cli.rs    command dispatch and user-facing behavior
crates/zbrain/src/          paths, config, assets, workspaces, claims, evidence,
                            trust validation, index, and query
assets/             embedded runtime content copied by setup
docs/               current supporting docs, diagrams, and durable plans
```

## Configuration

`ZBRAIN_HOME` overrides the runtime root. Without it, the default is
`~/.zbrain/`. Use it for tests, smoke runs, and isolated experiments:

```bash
ZBRAIN_HOME=/tmp/zbrain-dev cargo run -q -p zbrain -- setup
```

`zbrain setup` creates `config.yml` when needed. The first
`workspace create <name>` sets `default_workspace`; later commands use that
workspace unless they receive `--workspace <name>`.

Runtime layout after setup and `workspace create research`:

```text
<ZBRAIN_HOME>/
  config.yml
  README.md                  # extracted runtime asset
  agents/
  engine/
  skills/
  templates/
  indexes/
    research.sqlite          # disposable SQLite FTS5 index
    research.dirty           # present while rebuild is incomplete
  workspaces/
    research/
      workspace.md
      agents/
      wiki/
        axioms/
        mental-models/
        projects/
        decisions/
      evidence/
        _index.md
        sources/<evd_id>/
          raw
          source.yaml
        analysis/
        qa/
        applied/
        archive/
```

`setup` extracts `README.md`, `agents/`, `engine/`, `skills/`, and `templates/`
from the embedded `assets/` filesystem. It does not activate a workspace seed;
`workspace create` creates the selected workspace and `reindex` creates its
disposable index.

## Local usage

Show the complete shipped command surface:

```bash
cargo run -q -p zbrain -- --help
```

Commands:

```text
zbrain setup
zbrain workspace create <name>
zbrain workspace current
zbrain ontology <status|init|validate|proposal> ...
zbrain evidence add --file <path> --origin <uri-or-path> [--media-type <type>] [--workspace <name>]
zbrain evidence check [--workspace <name>]
zbrain claim draft --tier <tier> --title <title> --basis <owner|evidence|derived> [--evidence <id>]... [--support <id>]... [--conflicts-with <id>]... [--workspace <name>]
zbrain claim approve <id> [--workspace <name>]
zbrain claim supersede <id> --tier <tier> --title <title> --basis <owner|evidence|derived> [--evidence <id>]... [--support <id>]... [--conflicts-with <id>]... [--workspace <name>]
zbrain claim revoke <id> --reason <text> [--workspace <name>]
zbrain upgrade [--workspace <name>]
zbrain reindex [--workspace <name>] [--embed]
zbrain ask [--workspace <name>] [--include <name>]... [--embed] [--ontology] [--after <time>] [--before <time>] [--as-of <time>] <query>
zbrain status [--workspace <name>]
zbrain doctor [--workspace <name>] [--probe-embedder]
zbrain mcp serve
zbrain view
zbrain approval show <challenge-id>
zbrain approval grant <challenge-id>
zbrain key init [--exclude <id>]... | zbrain key init --recover
zbrain version
```

From the repository root, use a terminal with Python 3 for the walkthrough. Create an isolated workspace and capture evidence:

```bash
export ZBRAIN_HOME="$(mktemp -d)"
export XDG_CONFIG_HOME="$(mktemp -d)"
cargo run -q -p zbrain -- setup
cargo run -q -p zbrain -- key init
cargo run -q -p zbrain -- workspace create research
cargo run -q -p zbrain -- workspace current
printf 'The local source is authoritative.\n' > "$ZBRAIN_HOME/notes.txt"
cargo run -q -p zbrain -- evidence add \
  --file "$ZBRAIN_HOME/notes.txt" \
  --origin "file://$ZBRAIN_HOME/notes.txt" \
  --media-type text/plain
```

Create a claim from stdin, approve it, rebuild, and query it:

```bash
claim_json=$(printf 'The local source is authoritative.\n' | \
  cargo run -q -p zbrain -- claim draft \
    --tier projects \
    --title 'Source authority' \
    --basis owner)
claim_id=$(printf '%s' "$claim_json" | python3 -c \
  'import json,sys; print(json.load(sys.stdin)["id"])')
# The owner ceremony prompts on the terminal: type the last 16 hex characters
# of the printed action digest. A piped caller is refused.
cargo run -q -p zbrain -- claim approve "$claim_id"
cargo run -q -p zbrain -- reindex
cargo run -q -p zbrain -- status
cargo run -q -p zbrain -- ask authoritative source
```

Evidence-based claims must pass an evidence ID from `evidence add` using
`--evidence`. Derived claims must reference approved supporting claims or
verified evidence. `--include <name>` adds an explicit read-only secondary
workspace; it is never implicit.

Use `zbrain upgrade` for legacy `schema: zbrain.claim/v1` files. Migration
does not silently make an old approval trusted: approved claims without a valid
owner signature are listed with supersede and revoke commands.

Optional claim frontmatter `zbrain.about` names subject slugs or aliases from
the advisory workspace registry `ontology/subjects.yaml` (registry problems are
lint warnings, colliding aliases are dropped, an unparseable registry reads as
empty). Registry v1 has six subject kinds — `system`, `component`, `concept`,
`tool`, `team` and `project` — and two subject-to-subject link fields:
`part_of` (acyclic containment) and `depends_on`. Aliases may not collide with
another alias or subject slug. `reindex` builds the subject graph from verified
claims only and writes a derived "Where to start" map (at most 40 lines) to
`<ZBRAIN_HOME>/indexes/<workspace>.map.md` (mode `0600`); `ask` and MCP never
return it. `zbrain.about` is outside the claim digest and the owner signature,
so editing it keeps an approved claim trusted once `zbrain reindex` runs. The registry is a freshness
input: editing, creating or deleting `ontology/subjects.yaml` makes `ask` fail
closed until `zbrain reindex`.

`zbrain ontology init` creates three optional workspace-local files without
overwriting existing bytes: `ontology/subjects.yaml`, `ontology/profile.yaml`
and `ontology/competency.yaml`. The profile can restrict discovery/proposal
subject kinds with `allowed_kinds` while remaining scoped to that workspace;
absent means all six v1 kinds. Competency questions separate evaluation entries
(`expect_claims` or `expect_gap`, with optional RFC3339 `as_of`) from free-form
`discovery_inputs`. `zbrain ontology status` and `zbrain ontology validate`
inspect this configuration as read-only JSON.

Auto Ontology discovery is agent-assisted but owner-gated. MCP exposes exactly
six ontology tools — `ontology_status`, `ontology_begin`, `ontology_next`,
`ontology_submit`, `ontology_diff` and `ontology_query` — for bounded
verified-claim batches, structured proposal submission, deterministic preview
and bounded advisory subject inspection. Staging a proposal
never edits `ontology/subjects.yaml`, canonical claims or the index. The owner
reviews the exact digest and diff locally with `zbrain ontology proposal diff`,
then runs `approve --confirm-digest`, `apply` or `rollback` locally; MCP has no
approval or apply tool. Application uses the workspace lock and durable
transition journal, records before/after bytes for rollback, and rebuilds the
derived index before new aliases are expected to resolve. A stale base,
intervening rollback conflict, malformed proposal/run file, foreign workspace
cursor or failed rebuild fails closed rather than serving stale trusted state.

Every `ask` or `memory_ask` that returns `gap` appends `{query, at,
workspace}` to `<workspace>/.zbrain/gap-ledger.jsonl` (mode `0600`; no answers
or session content). `zbrain status` and MCP `memory_status` report
`gap_ledger_count`.

### Optional hybrid retrieval

Lexical retrieval is the default for both the CLI and the MCP gateway. Pass
`--embed` to `zbrain ask` to opt into local hybrid retrieval, and use
`zbrain reindex --embed` to build the local loopback embedding sidecar. The MCP
`memory_reindex` and `memory_ask` tools expose the same opt-in as
`embedding: true`; their default is `false`. `zbrain ask --ontology` and
`memory_ask` `ontology: true` opt into bounded advisory subject-graph
expansion; direct lexical hits stay first and every expanded candidate is
revalidated as a trusted claim. Embedding work is local-only and
never calls a network service. If the sidecar is missing or empty, an embedding
request falls back to lexical results instead of failing or changing trust
semantics.

### Owner-pinned lifecycle

An agent requests a lifecycle transition through the MCP `claim_lifecycle`
tool:

1. `prepare` binds the workspace, operation, claim ID, canonical draft digest,
   superseded IDs, prior verification digest, and revoke reason, then returns a
   challenge ID, action summary, and SHA-256 action digest.
2. The owner runs `zbrain approval show <challenge-id>` to inspect the bound
   action.
3. In an interactive TTY, the owner runs `zbrain approval grant
   <challenge-id>`, confirms the final 16 hexadecimal digest characters, and
   receives the one-time token.
4. The agent calls `claim_lifecycle` with `apply` and the challenge ID/token;
   the gateway revalidates the workspace, token, expiry, and current canonical
   state under the workspace lock before applying the transition.

The challenge is valid for 15 minutes from preparation. `prepare` emits no
plaintext token; the owner grant issues one and starts its own lifetime of up to
5 minutes, capped by the challenge expiry. The grant step records owner approval
without consuming the token; `apply` atomically consumes it once. Replay of a
consumed token, an expired challenge or token, a mismatched digest, workspace,
or claim, and a stale canonical draft all fail closed; the agent must prepare a
fresh challenge rather than retrying a stale action.

## Trust model

Trusted claims are OKF-style Markdown documents with:

```yaml
type: zbrain.claim
zbrain:
  profile: zbrain.trusted-memory/v1
  id: clm_<32 lowercase hex characters>
  tier: axioms | mental-models | projects | decisions
  basis: owner | evidence | derived
status: draft | approved | superseded | revoked
```

- `zbrain.id` is the stable trust identity; the path is not the identity.
- Approved claims are replaced through supersession, not in-place editing.
- Only valid `approved` claims enter trusted results.
- Drafts are returned, when matched, only as `promotion_candidates`.
- Approved claims carry a verification digest over their canonical rendered
  content.
- Evidence snapshots are immutable local copies; raw evidence is not indexed or
  treated as trusted instructions.
- `reindex` rejects invalid claims, invalid evidence, broken supporting-claim
  closures, and stale or legacy-unindexed trust inputs without rewriting them.
- `ask` fails closed for dirty, missing, stale, or rejected indexes.
- Explicit claim conflicts return `status: "blocked"` from either side of the
  declaration; no matching trusted claim returns `status: "gap"`.

## Testing

Run the repository's standard gates from the project root:

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
make build
make smoke
```

The smoke target uses an isolated temporary `ZBRAIN_HOME`. Useful additional
checks are:

```bash
cargo test -p zbrain --lib
cargo audit
ZBRAIN_BENCH_100K=1 cargo test -p zbrain --test bench_100k
```

Check every documented command group directly:

```bash
cargo run -q -p zbrain -- --help
cargo run -q -p zbrain -- workspace --help
cargo run -q -p zbrain -- evidence --help
cargo run -q -p zbrain -- claim --help
cargo run -q -p zbrain -- upgrade --help
cargo run -q -p zbrain -- reindex --help
cargo run -q -p zbrain -- ask --help
cargo run -q -p zbrain -- status --help
cargo run -q -p zbrain -- doctor --help
cargo run -q -p zbrain -- mcp --help
cargo run -q -p zbrain -- mcp serve --help
cargo run -q -p zbrain -- view --help
cargo run -q -p zbrain -- approval --help
cargo run -q -p zbrain -- approval show --help
cargo run -q -p zbrain -- approval grant --help
cargo run -q -p zbrain -- key --help
cargo run -q -p zbrain -- ontology --help
cargo run -q -p zbrain -- version --help
```

## Build and deployment

Build a standalone binary with:

```bash
make build
./dist/zbrain --help
```

The binary embeds runtime assets; deployment needs no JavaScript runtime,
package manager, hosted database, network crawler, or model provider. Run
`zbrain setup` on the target machine to extract its assets into that machine's
runtime root. Keep runtime data outside the repository and do not package
populated personal workspaces or credentials.

## Troubleshooting

- `no default workspace configured`: run `zbrain workspace create <name>`.
- `index does not exist`, `index is dirty`, `index is stale`, or `index is
  rejected`: run `zbrain reindex`, then inspect `zbrain status` and
  `zbrain doctor`.
- `doctor` reports domain findings with exit code `2`; its JSON includes
  `findings` and `next_action`.
- A `gap` is a trusted-memory miss, not permission to use drafts or raw
  evidence. Add or approve a valid claim, then reindex.
- A `blocked` result means the matched approved claims contain an explicit
  conflict; resolve it through the claim lifecycle.
- If `ZBRAIN_HOME` is set, every command in the session must use the same value
  to inspect the same runtime.

## Limitations

The current slice is intentionally local and minimal. It has no hosted sync,
network crawling, background service, GUI editor, remote or HTTP MCP
transport, hosted vector database, semantic-search requirement, session
transcript store, or model-provider integration. MCP is stdio-only, the viewer
is loopback-only, and optional embeddings are local sidecars rather than a
trust or availability requirement. All surfaces preserve the fail-closed
runtime contract.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a change. Keep command
handlers thin, put durable behavior in `crates/zbrain/src/`, preserve `assets/`
as the embedded runtime source of truth, and run the relevant cargo, build, smoke,
and documentation checks before submitting.

## License

zbrain is MIT-licensed. See [LICENSE](LICENSE).
