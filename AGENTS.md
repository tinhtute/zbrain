# AGENTS.md

Rust (stable toolchain via `rust-toolchain.toml`), Rust-native CLI in `crates/zbrain`. Cut over from Go at m8 (pre-cutover Go tree preserved under tag `v0.2.0-go-final`); the Go oracle lives in git history only. Do not reintroduce Bun/Node/TypeScript.

## Layout

- `crates/zbrain/src/main.rs` — binary entrypoint (thin dispatch, delegates to `cli`)
- `crates/zbrain/src/cli.rs` — arg parsing, dispatch, JSON/text output; version `0.9.0`
- `crates/zbrain/src/` — durable logic: paths, config, assets, setup, workspace, claims, evidence, lifecycle, transition, trust validation, lint, index (FTS5 via rusqlite bundled), query, embedder, approval, campaign; unit tests alongside each module
- `crates/zbrain/src/mcp/` — stdio MCP gateway (hand-rolled JSON-RPC)
- `crates/zbrain/src/view.rs` — loopback viewer (std TcpListener): HTTP and routes; `view/data.rs` decides what may be shown, `view/page.rs` and `view/graph.rs` render it
- `crates/zbrain/tests/` — integration suites (`eval_suite.rs`, `bench_100k.rs`, capture tests) + committed golden fixtures
- `assets/` — embedded source of truth (`include_dir`), copied by `zbrain setup`; never edit extracted runtime directly
- `docs/` — specs and authored docs; `docs/README.md` is the doc map

## Commands — use these exact forms

```bash
cargo test --workspace               # full gate (CI: ubuntu+macos)
cargo test -p zbrain --lib           # unit tests only
cargo test -p zbrain --test eval_suite   # eval suite
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo audit                          # dependency advisories (CI)
make build                           # → dist/zbrain + dist/zbrain.stripped (embeds assets/)
make smoke                           # release binary, full lifecycle in isolated ZBRAIN_HOME (uses trash)
cargo build --release                # CI release-mode build
git diff --check
./scripts/smoke.sh --bin ./dist/zbrain
```

CI order in `.github/workflows/test.yml` (push `master`/`v2/**`, PR→`master`): `cargo fmt --check` → `cargo test --workspace` → `cargo clippy -D warnings` → `cargo audit` → `make build` → stripped verify → `make smoke` → `git diff --check` → `cargo build --release`.

Verify CLI surface: `cargo run -q -p zbrain -- --help` and sub-helps (`workspace`, `evidence`, `claim`, `upgrade`, `reindex`, `ask`, `status`, `doctor`, `mcp serve`, `view`, `approval`, `key`, `ontology`, `version`).

## Workspace & Runtime Gotchas

- `ZBRAIN_HOME` overrides `~/.zbrain` for every command. Must be same value for the whole session; tests and smoke must use a temp dir (`mktemp -d`) and never touch real `~/.zbrain`. `make smoke` does this via `ZBRAIN_HOME=$tmp_home ./dist/zbrain setup`.
- `zbrain setup` extracts `README.md`, `agents/`, `engine/`, `skills/`, `templates/` directly under the runtime root. `workspace create <name>` then sets `default_workspace` in `config.yml`.
- Indexes are disposable SQLite FTS5 at `indexes/<workspace>.sqlite` with a `.dirty` marker during rebuild. Never commit or hand-edit them; rebuild with `zbrain reindex` (or `reindex --embed` for local hybrid). `ask` fails closed on missing/dirty/stale/rejected indexes — check `status`/`doctor` (doctor exits `2` on domain findings).
- `claim draft` reads body from **stdin**; metadata via flags. Lifecycle is `draft -> approved -> superseded|revoked` — approved claims are superseded, never edited in place. `claim approve` records `verified.at/by/digest` and signs them with the owner key; `reindex` validates before publishing.
- Approval signatures (ADR 0002): the owner key is `$XDG_CONFIG_HOME/zbrain-keys` (fallback `~/.config/zbrain-keys`), dir `0700` / files `0600`, created by `zbrain key init`; a symlink, a path inside `ZBRAIN_HOME`, or a loose mode fails closed. `verified` carries `alg`/`key_id`/`sig`; the digest blanks every `verified.*` field and `zbrain.about`, so signing or editing `about` never changes a digest. An approved claim without a valid signature is untrusted everywhere (`reindex`, `ask`, `--as-of`, `status`, viewer, MCP). Legacy approved claims are signed only by `zbrain key init` (per-workspace batch TTY ceremony, `--exclude`, key committed last; `--exclude` exists only on `key init`; run `zbrain upgrade` first); after that an unsigned approved claim can only be superseded or revoked, and `doctor` names it. `zbrain upgrade [--workspace <name>]` runs the OKF migration, then the v1→v2 (workspace-bound) resign TTY batch, then lists unsigned approved claims with a supersede/revoke command each; it never signs a legacy claim, and `doctor` names claims that need it. Lifecycle grants are owner-signed (`zbrain.grant/v1`), so every `apply` needs the key. Seeding the termination head blocks the resurrection of legacy superseded/revoked rows but does not re-sign them, so `ask --as-of` still answers `gap` for them (NG3). Tests and `make smoke` set a temp `XDG_CONFIG_HOME` outside the temp `ZBRAIN_HOME`.
- Termination head (ADR 0002, amendment 2026-12-08): every revoke or supersede appends one line `{workspace,id,digest,kind,at,by}` to the termination set `<workspace>/lifecycle/terminations.jsonl` and advances the owner-signed termination head `{key_dir}/heads/{runtime_hash}/{workspace}.yaml` (intent file `{workspace}.pending` beside it; readers fail closed while it exists). `claim revoke` and approving a superseding draft (CLI or MCP `apply`) need the owner key and a seeded workspace; a plain approve does not need a seed. `workspace create` signs an empty head when the key exists; older workspaces are seeded by `zbrain upgrade` (once the key exists) or `zbrain key init` in a TTY ceremony that confirms the last 16 hex of the set digest. An approved claim whose id is in the set is never trusted, at any digest. `reindex`, `ask`, `--as-of`, `status`, the viewer, MCP, `--include` and support/conflict closure check the set against the live head. `doctor` names head findings (unseeded, set/head mismatch, bad signature, pending intent). The set is a trust input; the index's `termination_state` (index schema 6) pins the head counter and set digest, and a pending intent fails reads through the live head check. `key init --recover` re-signs verified heads.
- Every `ask`/`memory_ask` that returns `gap` appends `{query, at, workspace}` to `<workspace>/.zbrain/gap-ledger.jsonl` (`0600`, no answers); `status`/`memory_status` report `gap_ledger_count`. Optional claim `zbrain.about` + advisory `ontology/subjects.yaml`; `reindex` writes a derived "Where to start" map to `<ZBRAIN_HOME>/indexes/<workspace>.map.md` (`0600`, ≤40 lines, built from verified claims only, never returned by `ask`/MCP). Ontology discovery/proposal staging is MCP-readable metadata only; owner review, approval, apply and rollback stay CLI-local, never rewrite the signed payload, digest, or signature; `link_claim` may update only digest-blanked `zbrain.about`, and ontology edges remain advisory rather than trusted evidence.
- `ask` default is lexical; `--embed` opts into local loopback embedding sidecar (also `memory_ask`/`memory_reindex` `embedding: true`). Missing sidecar falls back to lexical, no network calls.
- `mcp serve` is stdio-only (stdout=protocol, stderr=diagnostics). Protocol revisions: legacy handshake `2025-06-18`…`2025-11-25`, stateless `2026-07-28` (`server/discover`, per-request `_meta`); no Tasks/MRTR/subscriptions extensions; schema-invalid tool input → `isError`, oversized/unknown → `-32602`, server faults → `-32603`. `view` binds `127.0.0.1` only, `GET`/`HEAD` only, `Host` must be `127.0.0.1:<port>`/`localhost:<port>` (else 421; missing 400), strict CSP/`nosniff`, no CORS. `script-src` is `'none'` everywhere but `/w/<ws>/graph`, which pins `assets/view/graph.js` by hash. `view` serves only the workspaces fixed at launch (default, or each `--workspace <name>`), and never writes (no gap-ledger row). Owner-pinned lifecycle: `claim_lifecycle prepare` → `approval show <id>` → `approval grant <id>` (TTY, confirm last 16 hex of digest) → `claim_lifecycle apply`. Challenge 15m, token 5m capped by challenge, single-use.
- File modes enforced in `crates/zbrain/src/paths.rs`: dirs `0700`, mutable metadata/canonical Markdown `0600`, evidence snapshots+`source.yaml` `0400`, derived indexes/dirty `0600`. Extracted program assets (`setup`) are non-secret docs at `0644`/`0755`, matching the oracle.

## Trust Rules — do not violate

- Workspace isolation is hard: never read across workspaces without explicit `--include <name>` (read-only secondary).
- Evidence snapshots (`evidence add --file <path> --origin <uri>`) are immutable local copies; raw evidence is untrusted, never indexed.
- Only `type: zbrain.claim` + `zbrain.profile: zbrain.trusted-memory/v1` with `status: approved` and valid digest/closure may enter trusted results. Drafts are `promotion_candidates` only. Conflicts → `status: "blocked"`, no match → `status: "gap"` (not permission to use drafts/evidence).
- `reindex` rejects invalid claims/evidence/broken `support` closures without rewriting canonical files.
- Any new file `reindex` reads is a trust input: add its kind in `manifest.rs`, its validator arm in `index_state.rs`, its path in `index.rs` `is_trust_input_path`, plus tests that an edit, a creation and a deletion each make `ask` fail closed (see `ontology/subjects.yaml`, `tests/slim_graph.rs`). Verifiers check this on every diff that touches `index.rs`.

## Assets & Style

- After editing `assets/`, rebuild and run tests+smoke — binary embeds them.
- Skill files `assets/skills/*/SKILL.md` require frontmatter `name`, `description`, `version`. Templates use `{{placeholder}}` tokens; claim templates must be OKF Markdown; evidence `source.yaml` must match `evidence.rs`.
- Keep handlers thin, put durable behavior in `crates/zbrain/src/`. Use `trash`, never `rm` (see `Makefile:32,40`). Use `cargo fmt`; no extra linter config beyond clippy `-D warnings`.
- Gitignored: `dist/`, `harness.db*`, `.kit/`, `.opencode/`, `workspaces/`, `.cache/` — never commit runtime output or secrets.

## Commits & Docs

- Conventional Commits: `feat(cli): ...`, `fix(runtime): ...`, `docs(spec): ...` with specific scope.
- Authoritative sources: `README.md`, `CONTRIBUTING.md`, `trusted-memory-spec.md`, `docs/trusted-agent-gateway-spec.md`. If docs conflict with `cargo run -q -p zbrain -- --help` or `crates/zbrain/src/`, trust the executable.

<!-- ZHRN:BEGIN -->
## Harness

Start from the requested outcome; the repository is the system of record. Read `.monows/WORKFLOW.md` and only the material the task needs.

- Answers, reviews, diagnoses, plans, and status reports are read-only.
- A bounded change needs no plan: implement and validate.
- Use one `.monows/plans/active/` file when work spans sessions, has dependencies, or needs recovery; move it to `.monows/plans/completed/` only after validation.
- Before adding an externally observable policy, find its repository authority; IF materially different choices remain open → stop before edits (a configurable default is not authority).
- Claim completion only with executable or observable evidence.

`zhrn` installs, updates, and uninstalls the harness; `zhrn plan` moves a plan one appended block line per transition. There is no task database. There is no parallel control-plane state.
<!-- ZHRN:END -->
