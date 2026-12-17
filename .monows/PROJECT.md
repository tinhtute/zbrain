# PROJECT — identity (answer inline; this is the single forced write step at
# brainstorm lock; keep the whole file at or under 50 lines)

## What is this project?
- `zbrain` is a local-first, Rust-native CLI for workspace-isolated trusted
  memory: canonical OKF Markdown claims, immutable evidence snapshots, a
  disposable SQLite FTS5 index, and fail-closed trusted context JSON for
  coding agents.

## Who is it for?
- Solo developers and small teams running coding agents (Claude Code, Codex,
  OpenCode, Cursor) locally who need agents to read only explicitly approved,
  digest-verified knowledge — never drafts or raw evidence.

## Non-goals
- LLM/model-provider calls from zbrain core; HTTP/remote MCP transport;
  hosted sync, team auth, background services, GUI; network crawling or
  connectors fetching remote sources; session transcript storage; viewer
  mutation APIs or remote binds.

## What are the gate commands?
- run from: repository root
- tests: `cargo test --workspace` · `make smoke`
- types: n/a (Rust type checking runs inside every cargo build/test)
- lint: `cargo clippy --workspace --all-targets -- -D warnings` · `cargo audit` · `git diff --check`
- build: `make build` · `cargo build --release`
- format: `cargo fmt --all -- --check`

## Architecture in one breath
- runtime shape: thin CLI in `crates/zbrain/src/main.rs`/`cli.rs`; durable behavior in
  `crates/zbrain/src/`; stdio MCP gateway in `crates/zbrain/src/mcp/`; loopback viewer in
  `crates/zbrain/src/view.rs`
- where state lives: `~/.zbrain` (or `ZBRAIN_HOME`) — canonical OKF Markdown
  claims (0600), immutable evidence snapshots (0400), disposable SQLite FTS5
  indexes (0600, rebuildable via `zbrain reindex`)
- entrypoints: `zbrain` CLI, `zbrain mcp serve` (stdio), `zbrain view`
  (127.0.0.1 only)

## What are we working on right now?
- plan: `.monows/plans/active/auto-ontology-v0-9.md` (Auto Ontology MVP delivery). Last completed: `.monows/plans/completed/lean-from-knowledge-wiki.md` (measure → cut → add, borrowing from knowledge-wiki; merged in #34). `.monows/plans/active/harness-improvement-trust-inputs.md` (retro note, old shape — not a `zhrn plan` block) awaits a fresh rerun.
- production LOC ceiling (`scripts/lean-baseline.sh`): 23,159. The owner raised it from 23,089 on 2026-12-05 for two-way conflict blocking (#40); later work may only lower it.
