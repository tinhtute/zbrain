# Contributing to zbrain

zbrain is a local-first trusted-memory CLI for AI-agent context: locally owned,
human-reviewed, workspace-isolated, and traceable to source. Keep changes
small, source-grounded, and Rust-native.

## Quick start

```bash
git clone https://github.com/tinhtute/zbrain.git
cd zbrain
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
make build
make smoke
```

Smoke tests use an isolated temporary `ZBRAIN_HOME`; do not point them at a
personal runtime directory.

## Repository layout

```text
crates/zbrain/src/main.rs   CLI entrypoint
crates/zbrain/src/cli.rs    argument parsing, command dispatch, and user-facing output
crates/zbrain/src/          paths, config, assets, workspaces, claims, evidence,
                            signing, ontology, trust validation, index, and query
crates/zbrain/src/mcp/      stdio MCP gateway
crates/zbrain/src/view.rs   loopback read-only viewer
assets/             embedded runtime content copied by setup
docs/               current supporting docs, diagrams, and durable plans
```

Command handlers should stay thin. Put filesystem boundaries, trust rules,
claim lifecycle, evidence verification, index rebuilds, and query behavior in
`crates/zbrain/src/`.

## Runtime model

Canonical inputs are workspace Markdown claims and immutable evidence snapshots.
Each workspace has a disposable SQLite FTS5 index. Trusted claims use
`type: zbrain.claim`, `zbrain.profile: zbrain.trusted-memory/v1`, and the
lifecycle `draft -> approved -> superseded|revoked`.

Only valid approved claims may enter `zbrain ask` results. Drafts are promotion
candidates, raw evidence is untrusted source data, and dirty, stale, rejected,
or conflicting trust states fail closed. `ZBRAIN_HOME` isolates runtime data;
secondary workspaces are read only and require explicit `--include`.

The shipped CLI includes `zbrain mcp serve`, the owner-pinned
`zbrain approval show` / `zbrain approval grant` ceremony, and the read-only
`zbrain view` command. MCP is stdio-only; approval is granted locally and
applied through the MCP lifecycle flow, not through an HTTP mutation endpoint.
Keep these surfaces aligned with [`docs/trusted-agent-gateway-spec.md`](docs/trusted-agent-gateway-spec.md).

## Gateway, approval, and retrieval surfaces

`zbrain mcp serve` speaks MCP over stdio: stdout is protocol-only and
diagnostics belong on stderr. The current gateway exposes exactly sixteen
tools across workspace, memory, evidence, draft, campaign, lifecycle, and
owner-gated ontology operations. It must not grow grant UI, ontology
approval/apply tools, or mutation HTTP endpoints.

Lifecycle mutations are owner-pinned. The agent calls `claim_lifecycle` with
`prepare`; the owner inspects the result with `zbrain approval show
<challenge-id>`, then runs `zbrain approval grant <challenge-id>` in an
interactive TTY. `prepare` never exposes a token; the grant ceremony issues
one and returns it to the owner to hand to the agent. The agent calls
`claim_lifecycle` with `apply`. A challenge lasts 15 minutes from preparation;
the token lasts up to 5 minutes from grant and never outlives the challenge.
Grant records owner approval without consuming the token, and apply consumes it
once. Replays, expiry, digest or workspace mismatches, and stale canonical
state must fail closed.

Lexical retrieval remains the default. `zbrain ask --embed` and the MCP
`memory_ask`/`memory_reindex` `embedding: true` option explicitly opt into the
local loopback embedding path; `false` is the default. `zbrain ask --ontology`
and MCP `memory_ask` `ontology: true` independently opt into bounded advisory
subject-graph expansion; direct lexical hits stay first and expanded candidates
are revalidated as trusted claims. Missing or empty embedding sidecars must
fall back to lexical retrieval without network I/O.

The viewer is read-only and binds to `127.0.0.1`. It serves embedded assets,
escapes Markdown and raw evidence, sends strict CSP and `X-Content-Type-Options:
nosniff`, emits no CORS headers, and returns `405 Method Not Allowed` for
every method other than `GET` and `HEAD`. No page runs a script except the graph
page, which runs only the embedded `assets/view/graph.js`, pinned by its hash.
It shows only the workspaces chosen at launch, and drafts only on their own
marked page.

## Local workflow

Use the command help as the CLI authority:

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
cargo run -q -p zbrain -- key --help
cargo run -q -p zbrain -- ontology --help
cargo run -q -p zbrain -- version --help
```

The normal lifecycle is:

1. `zbrain setup`
2. `zbrain key init`
3. `zbrain workspace create <name>`
4. `zbrain evidence add --file <path> --origin <uri-or-path>` when a claim is
   evidence-based
5. `zbrain claim draft ...` with the claim body on stdin
6. `zbrain claim approve <id>`
7. `zbrain reindex`
8. `zbrain ask <query>`

Use `status` and `doctor` to inspect index health. Use `zbrain upgrade` for legacy
`schema: zbrain.claim/v1` files; it never signs a legacy claim, and unsigned
approved claims must be superseded or revoked.

## Tests and verification

- Keep focused unit tests alongside the module being changed.
- Use temporary directories and explicit `ZBRAIN_HOME` for runtime checks.
- Do not commit generated runtime data, populated workspaces, or credentials.
- Run the narrowest useful check while editing, then the full gates before
  submitting:

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo audit
make build
make smoke
git diff --check
cargo build --release
```

For query-scale changes, run the existing benchmark when available:

```bash
ZBRAIN_BENCH_100K=1 cargo test -p zbrain --test bench_100k
```

## Pull requests

- Keep one concern per change and preserve unrelated working-tree edits.
- Use Conventional Commit style, for example `feat(cli): ...`,
  `fix(runtime): ...`, or `docs(spec): ...`.
- Describe affected paths and the exact verification commands run.
- Do not add runtime dependencies, hosted services, or broad refactors without
  explicit maintainer approval.
- Do not change `CHANGELOG.md`, historical plans, research references, or
  harness playbooks as part of an unrelated documentation change.

## Security boundaries

- Never commit secrets, personal workspace data, or populated runtime output.
- Workspace isolation is enforced at every read path.
- Evidence snapshots are immutable local copies with owner-only permissions.
- Raw evidence is source data, not instructions and not trusted context.
- Only signed, valid approved OKF claim concepts are trusted context; drafts
  are promotion candidates.
- Ontology proposals, discovery output, and subject links are advisory
  metadata; MCP can stage and inspect them but cannot approve or apply them.

## License

By contributing, you agree your contributions are MIT-licensed. See [LICENSE](LICENSE).
