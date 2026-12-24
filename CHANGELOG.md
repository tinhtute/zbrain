# CHANGELOG

## Unreleased

## [0.10.0](https://github.com/tinhtute/zbrain/releases/tag/v0.10.0) (2026-12-18) — viewer navigation

- Switch between workspaces selected at launch and browse library sections
  with horizontal tabs.
- Graph Back and Forward restore the selected node, viewing angle and zoom.
  If the browser discards older history entries, navigation may stop at the
  oldest retained entry. Reload the page to recover.

The release includes Linux x86_64 binaries.
See [#108](https://github.com/tinhtute/zbrain/pull/108) and
[#109](https://github.com/tinhtute/zbrain/pull/109).

## 0.9.0 (2026-12-17) — advisory ontology

Auto Ontology is now end-to-end: an external agent can inspect verified
claims in bounded batches, stage ontology proposals through MCP, and the
workspace owner can review, apply, rebuild, evaluate, or roll them back
locally. Ontology links remain advisory navigation metadata; only signed,
verified claims remain trusted evidence.

### Upgrade
- No claim, key, termination, or index schema migration is required. Run
  `zbrain reindex` after upgrading if you want existing workspaces to refresh
  derived ontology navigation immediately.
- Run `zbrain ontology init [--workspace <name>]` to create the optional
  registry, profile, and competency-question files without overwriting any
  existing bytes.

### Added
- Workspace ontology configuration: registry v1 compatibility, scoped
  profiles, competency questions, file-preserving `zbrain ontology init`, and
  read-only `zbrain ontology status|validate` inspection.
- Versioned ontology proposals with deterministic diffs, validation,
  workspace-local durable storage, local `ontology proposal` review,
  digest-pinned approval, application, rejection, history and rollback.
- Resumable discovery campaigns over verified approved claims. MCP exposes
  `ontology_status`, `ontology_begin`, `ontology_next`, `ontology_submit`,
  `ontology_diff`, and `ontology_query`; MCP cannot approve or apply a
  proposal.
- Bounded advisory ontology retrieval. `zbrain ask --ontology` and MCP
  `memory_ask` with `ontology: true` are explicit opt-ins; direct lexical hits
  stay first and every expanded candidate is revalidated as a trusted claim.
- Ontology coverage diagnostics in `zbrain ontology status` and lint output:
  claims without subjects, unused subjects, and unanswered competency
  questions are reported as advisory warnings.
- Read-only viewer ontology surfaces: subject directory, directional
  relationship graph, and redacted proposal review/history under
  `/w/<workspace>/ontology…`, separate from the evidence graph.
- Held-out retrieval-comparison and recovery regression coverage for alias
  navigation, unsupported answers, concurrent edits, interrupted apply,
  rebuild recovery, and rollback.

### Changed
- Atomic trusted-file publication is centralized. Canonical claims, approval
  and discovery metadata, generation state, signing keys, termination state,
  ontology files, and transition journals use create-new sibling temporary
  files, full write plus fsync, and atomic replace or create-only publication.
- File modes are now set on the open temporary descriptor before publication;
  trusted transition publication no longer performs post-publication pathname
  chmod, and fixed-name key temporaries were removed.
- MCP handler plumbing is consolidated without changing tool schemas, output
  ordering, validation order, error envelopes, or timeout behavior.
- The measured production LOC baseline is reduced from 34,569 after the
  ontology rollout to 34,234, with the docs-drift metric restored to zero.

### Security
- Staging or submitting an ontology proposal never edits trusted claims,
  evidence, the registry, or the derived index. Owner approval, application,
  and rollback remain local CLI operations outside MCP.
- Ontology application never rewrites the signed claim payload, digest, or
  signature. Applying `link_claim` may rewrite only the digest-blanked advisory
  `zbrain.about` field in the claim file, plus the advisory registry.
- Workspace isolation remains fail-closed for foreign cursors, proposal ids,
  claim ids, cross-workspace includes, and proposal review.
- Transition recovery preserves concurrent external edits and refuses
  non-atomic trusted mutation on filesystems without atomic exchange support.

### Fixed
- Interrupted ontology application, deletion, rebuild, rollback, and
  multi-file transition recovery now recover consistently without hiding
  captured concurrent writes.
- Create-only ontology initialization cannot replace existing files, and
  temporary-name exhaustion is no longer confused with an existing target.
- Generation, campaign, discovery, and proposal metadata preserve distinct
  create/write/sync/publish error text under filesystem failure injection.

## 0.8.0 (2026-12-16) — knowledge reader

The viewer is rebuilt as a reader for approved claims, with search and a graph
of their recorded relations. It now shows only the default workspace unless
`--workspace` names others.

### Added
- `zbrain view` is now a knowledge reader: a workspace sidebar, a searchable
  claim list, a reader with source excerpts and review details, and an
  interactive graph of the recorded relations (support, sources, conflicts).
- Viewer search. It is off while the index is missing, stale or broken, with
  the command that repairs it; verified claims can still be read. Searches are
  never written to the gap ledger.
- `zbrain view --workspace <name>` (repeatable) chooses the workspaces to show.

### Changed
- `zbrain view` shows only the default workspace unless `--workspace` names
  others, and the choice is fixed at launch.

### Security
- The viewer API no longer serves drafts, expired, revoked or unverified claims,
  or evidence that no shown claim cites. Drafts have their own marked page.
- A workspace that cannot be read is now an error, not an empty list. Files that
  fail verification or cannot be parsed are counted, also in the
  `X-Zbrain-Failed-Files` header of `/api/claims`.
- The graph page runs one embedded script, pinned by hash in its CSP. Every
  other page keeps `script-src 'none'`.

## 0.7.0 (2026-12-09) — signed termination head

Revoke and supersede are now recorded in an owner-signed termination head, so
editing a claim file can no longer bring a revoked or superseded claim back.
Each workspace needs a one-time seed in a TTY before revoke and supersede work.

### Upgrade (do this first)
1. Seed each workspace's termination head in a TTY. With an owner key, run
   `zbrain upgrade --workspace <name>` for each workspace. Without one, run
   `zbrain upgrade`, then `zbrain key init`, which seeds every workspace
   after the key commits. The
   ceremony lists each revoked or superseded claim, then asks for the last 16
   hex characters of the set digest, even when the set is empty. Review the
   list on a clean checkout verified against git. Revoke and supersede refuse
   until the workspace is seeded. With a key, `doctor` exits `2` with
   "termination head: workspace <name> is not seeded" until then, and
   `ask --as-of` answers `gap` for every revoked or superseded claim.
2. `zbrain reindex` — the index schema is now 6 (it adds a reverse lookup for
   declared conflicts, and it records the termination head), so 0.6.0
   indexes fail closed with "unsupported index schema version" until rebuilt.
   Run it after seeding, because a seed marks the index dirty.

### BREAKING
- `claim revoke` now needs the owner key (MCP `claim_lifecycle apply`
  already did), and both refuse in a workspace that is not seeded. The
  approval of a draft that supersedes (CLI `claim approve` or MCP `apply`)
  already needed the key and now also needs a seeded workspace. A plain
  approve does not need a seed.
- `zbrain key init` now needs a TTY whenever a workspace exists, even with no
  approved claims to sign, because it seeds every workspace.
- `zbrain upgrade` with an owner key needs a TTY until the workspace is
  seeded, even when nothing needs re-signing. A scripted upgrade that ran
  without a TTY before now fails until the seed is done once.

### Added
- Termination head (ADR 0002, amendment 2026-12-08). Every revoke or
  supersede appends one line to the per-workspace termination set
  `lifecycle/terminations.jsonl` and advances an owner-signed termination head
  in the key directory (`heads/<runtime_hash>/<workspace>.yaml`). `reindex`,
  `ask`, `--as-of`, `status`, the viewer, MCP, `--include` and support and
  conflict closure never trust an approved claim whose id is in the set. A
  set or head that does not match fails closed. This closes resurrection by
  editing a claim file: moving a terminal transition's `at` into the future,
  or deleting it and setting `status: approved`.
- `zbrain upgrade` and `zbrain key init` seed unseeded workspaces through a
  TTY ceremony. `workspace create` signs an empty head when the owner key
  exists. `key init --recover` verifies every termination head under the
  retired key and re-signs it under the new key. `doctor` names head
  findings: unseeded, set without a head, head without a set, digest
  mismatch, bad signature, refused key, pending intent and invalid files.

### Changed
- Declared conflicts block in both directions. A query that returns only the target of a `conflicts_with` declaration now answers `blocked` with the pair, the same as a query that returns the declaring claim. Before, only returned claims' own declarations were checked, so the target side answered `ready`. The declarer must be trusted at the query instant (approved and signed, or historically verified under `--as-of`, and not stale); a draft or stale declarer blocks nothing. The golden row `ready-conflict-one-way-target` is now `blocked-conflict-target-side`.

### Fixed
- `ask --as-of`: the middle link of a supersession chain (v1 → v2 → v3) now answers with v2 for a time inside v2's active window. Before, v2's own approval, recorded as a "supersede" transition, was read as its end, so the query returned `gap`. Only the terminal supersede or revoke transition ends a claim's window now. The golden row `asof-chain-middle` and its baseline are updated.

## 0.6.0 (2026-12-05) — lean runtime, gap ledger and subject map

Fewer commands and owner steps, a measured answer baseline, and a security fix
for the signing dependency. The signing and fail-closed trust core is unchanged.

### Upgrade (do this first)
1. `zbrain upgrade` — replaces `migrate okf` and `claim resign`, which are
   removed. It migrates pre-OKF claims, re-signs v1 signatures as v2, and lists
   unsigned approved claims with a supersede and a revoke command each.
2. `zbrain reindex` — the index schema is now 4, so older indexes fail closed
   with "unsupported index schema version" until rebuilt.
3. MCP clients pinned to `2024-11-05` or `2025-03-26` now negotiate
   `2025-11-25`.

### Changed
- `zbrain upgrade [--workspace <name>]` replaces `migrate okf` and `claim resign` (both removed). It runs the OKF migration, then the v1 to v2 resign TTY batch, then lists unsigned approved claims with a supersede and a revoke command each. It never signs a legacy claim; before `key init` it prints a note to run `key init`. `--exclude` exists only on `key init`. JSON nests the migration summary under `migration`.
- Every `ask`/`memory_ask` that returns `gap` appends `{query, at, workspace}` to `<workspace>/.zbrain/gap-ledger.jsonl` (mode 0600; no answers or session content). `zbrain status` and MCP `memory_status` report `gap_ledger_count`.
- Optional claim frontmatter `zbrain.about` plus the advisory workspace registry `ontology/subjects.yaml` (problems are lint warnings, colliding aliases are dropped, an unparseable registry reads as empty). `reindex` builds the graph from verified claims only and writes a derived "Where to start" map (at most 40 lines) at `<ZBRAIN_HOME>/indexes/<workspace>.map.md` (mode 0600); `ask` and MCP never return it. `zbrain.about` is outside the digest and the signature, so editing it keeps an approved claim trusted. Editing, creating or deleting the registry makes `ask` fail closed until `reindex`.
- Viewer: `/api/claims` with spans now returns valid JSON (it was invalid before); JSON control characters use the short `\b` and `\f` escapes.
- MCP: protocol revisions `2024-11-05` and `2025-03-26` are retired. A legacy initialize that asks for them negotiates to `2025-11-25`, and `server/discover` advertises `2026-07-28`, `2025-11-25` and `2025-06-18`.
- Index schema version 4 (the registry is a trust input). Older indexes fail closed with "unsupported index schema version" until `zbrain reindex`.
- Security: `ed25519-dalek` 2.2 → 3.0 (pulls `curve25519-dalek` 5.1) for RUSTSEC-2026-0620. Signatures are byte-identical (RFC 8032 test vector pinned), so existing approvals and keys keep verifying. Key generation now uses `getrandom` 0.4 (`SysRng`) as the OS CSPRNG.
- Docs: surface proof, README, site docs and agent rules synced to the current CLI; `assets/engine/*-rules.md` no longer name removed commands.

## 0.5.0 (2026-11-17) — signed approvals and trust hardening

Closes the nine trust breaks from the 2026-11-09 audit
(`docs/audit/2026-11-09/`). Approved claims now need the owner's signature.

### Upgrade (do this first)
1. `zbrain migrate okf` — only if a workspace still holds pre-OKF claims.
   Claims migrated after key init have no signing path.
2. `zbrain key init` — create the owner key outside the runtime root and sign
   existing approved claims in one batch owner ceremony per workspace
   (`--exclude <id>` skips one). The key is written last, so a cancelled run
   leaves nothing behind.
3. `zbrain claim resign` — only if you ran a pre-release `key init`; upgrades
   v1 signatures to the workspace-bound v2.
4. `zbrain reindex`; `zbrain doctor` reports no unsigned approved claim.

Until step 2 runs, every existing approved claim is untrusted and `ask`
answers `gap` or fails closed.

### Changed (breaking: approved claims now require an owner signature)
- An approved claim is trusted only when it carries an Ed25519 signature over
  its verification digest, made with the owner key file from ADR 0002. The key
  lives outside the runtime root at `$XDG_CONFIG_HOME/zbrain-keys` (fallback
  `~/.config/zbrain-keys`), directory `0700`, files `0600`; a symlinked key
  path, a path inside `ZBRAIN_HOME`, or a looser mode fails closed.
  `reindex`, `ask`, `ask --as-of`, `status`, the viewer, and the MCP resources
  reject unsigned or badly signed approved claims through one shared path.
  **Existing approved claims are untrusted until signed at key init**: run
  `zbrain migrate okf` first if a workspace still holds pre-OKF claims, then
  `zbrain key init` once. It lists every approved claim in every workspace
  (id, title, approval time, digest), asks for each workspace's batch digest
  suffix, honors `--exclude`, signs the confirmed claims with the new key, and
  only then commits the key. An approved claim that appears after key init has
  no signing path: `doctor` names it, and the owner supersedes or revokes it.
  `zbrain claim resign` only upgrades a claim that already carries a valid
  pre-release v1 signature. A lost private key needs
  `zbrain key init --recover`, which prints the new key id, writes it only when
  the owner types that id, and retires the previous keys so existing claims
  keep verifying. Revoke and supersede transitions are not signed yet
  (follow-up), so a legacy superseded or revoked claim cannot be restored by
  signing, and `ask --as-of` reports those historical rows as a gap until the
  follow-up signs transitions.
- `verified` gains `alg`, `key_id`, and `sig`. The verification digest blanks
  all `verified.*` fields, so signing a claim never changes its digest and
  legacy files render byte-identically.

### Security
- An owner grant on a lifecycle challenge is now signed with the owner key
  (`zbrain.grant/v1`) and verified by `apply`. Before, a writer of the
  challenge file could mark it granted with a token hash of its choice and
  have `apply` sign the claim. Every lifecycle `apply`, revoke included, now
  needs the owner key; without it the grant fails after the owner confirms.
- The approval signature now binds the workspace (`zbrain.approval/v2`). A
  signed claim copied into another workspace no longer verifies there.
- `claim resign` no longer signs an approved claim that has no valid
  signature. Before, a writer could strip the signature off an approved claim,
  rewrite it with a recomputed digest, and have the owner re-sign it.

### Fixed
- `ask` checks a returned claim's declared `conflicts_with` targets against the
  whole workspace, not only the returned page. An approved conflicting claim
  that ranks outside the top-N now blocks the answer instead of leaving it
  `ready`. The target must pass the same trust rule as a returned claim
  (manifest binding, digest, owner signature, evidence closure, and the
  `--as-of` instant), so an unverified or unsigned target neither blocks nor
  unblocks. Covers MCP `memory_ask` and `ask --as-of`.
- `ask --embed` no longer answers `ready` from a vector that has nothing to do
  with the query. Vector results now count as evidence only when they share a
  meaningful token (a non-stopword of three or more characters) with the query;
  otherwise the answer falls back to the lexical result, which reports `gap`.
  `--embed` therefore widens recall to partial token overlap, not to unrelated
  claims: the loopback embedder is a hashed bag-of-words and has no paraphrase
  recall. The same rule covers MCP `memory_ask`.
- The viewer, MCP claim resource, `status`, and `memory_status` read claims
  through one verified path: an approved claim whose canonical file was
  tampered after approval is dropped or reported as invalid, never served as
  approved. `lint`/`doctor` report invalid claims as findings. Repair and
  owner-ceremony paths still read the canonical file so a tampered claim can
  be revoked or migrated.
- `claim approve` runs the owner ceremony: a piped caller is refused, and
  approval requires confirming the last 16 hex characters of the action digest
  on an interactive TTY — the same challenge/grant path as `approval grant`.
  The TTY check is owner-presence friction, not a security boundary: any pty
  passes it; owner proof is the signature above. `make smoke`
  and the audit repros drive the real ceremony through
  `scripts/owner-approve.py`.
- Plain `ask` (and MCP `memory_ask`) now applies `stale_after` the same way
  `ask --as-of now` does: an approved claim at or past its `stale_after` is
  not trusted, so the answer is `gap` instead of `ready`. A stale approved
  claim no longer takes part in conflict blocking in either direction: one
  named in another claim's `conflicts_with` does not block it, and its own
  `conflicts_with` blocks nothing, matching `--as-of now`
  (`trusted-memory-spec.md` §9). `doctor` uses the same boundary (stale at or after
  `stale_after`).
- A non-claim `.md` anywhere under `wiki/` (outside the tier folders, or a
  non-claim file inside one) now makes the index stale before reindex instead
  of silently passing freshness and bricking `ask` after the next reindex.
  `ask`, `reindex`, and `doctor` name the file and the fix (move it out of
  `wiki/` or make it a valid claim), and `doctor`'s `next_action` says so.
  `reindex` and MCP `memory_reindex` add `legacy_files: [{path, error}]`,
  omitted when empty.
- The viewer accepts only `Host: 127.0.0.1:<port>` or `localhost:<port>` for
  its bound port, closing DNS-rebinding reads. A missing `Host` gets 400; any
  other host, port, or a repeated `Host` gets 421 with an empty body.
  `view --help`, the site docs, and the gateway spec state the rule.
- When a rejected index has both a non-claim wiki file and other invalid trust
  inputs, the error now says so ("N other invalid trust inputs also block the
  index; zbrain reindex lists them") and `doctor`'s `next_action` names both
  fixes, so moving the file is not presented as the whole fix. The count is
  taken from the wiki as it is now, so it stays right when files are added or
  moved after the rejected rebuild.

### Security
- `rusqlite` 0.32 → 0.41 (bundled SQLite) for RUSTSEC-2026-0459.

### Notes
- 100k-claim corpus `ask` p95 proof recorded with a release build
  (`crates/zbrain/tests/bench_100k.rs`).

## 0.4.0 (2026-09-06) — Rust cutover

The Go implementation is replaced by a Rust workspace with verified
behavioral parity. Trust contract, file layouts, and CLI surface unchanged.

### Changed
- Runtime rewritten in Rust (`crates/zbrain`): same OKF Markdown claims,
  immutable evidence snapshots, FTS5 index (rusqlite bundled), fail-closed
  trusted retrieval, owner-pinned approval ceremony, stdio MCP gateway,
  loopback viewer
- CI, Makefile, AGENTS.md, and docs are Rust-authoritative (`cargo test`,
  `cargo clippy -D warnings`, `cargo fmt --check`, `cargo audit`)
- Binary shrinks from ~22M to ~4.4M (3.8M stripped)

### Fixed
- Replaced unsound `serde_yml`/`libyml` (RUSTSEC-2025-0067/0068) with
  pure-Rust `yaml-rust2` for frontmatter parsing
- Hardened viewer accepted sockets (blocking mode) and capped MCP frame
  buffer at 8 MiB (session-fatal)

### Notes
- Pre-cutover Go tree preserved under tag `v0.2.0-go-final`
- Decision record: `docs/adr/0001-go-to-rust-cutover.md`

## 0.3.1 (2026-08-26) — docs site + Pages deploy + CI runtime bumps

Docs site and landing page ship to GitHub Pages; CI actions move off the
deprecated Node 20 runtime. No Go runtime or trust contract change.

### Added
- `site/` — static docs site + landing page (vanilla HTML/CSS/JS, Hallmark Garden design, teal primary `#124b68`): landing, getting-started, concepts, CLI reference (from real `--help`), MCP gateway, architecture; deployed by `.github/workflows/pages.yml` to `https://therealtinhtute.github.io/zbrain/`
- `site/assets/` — diagrams copied from `docs/diagrams/` (originals untouched)

### Changed
- Masthead centered with brand on its own row; active nav link bold + 1px underline; main column widened to min 50% of viewport (capped 60rem)

### Fixed
- CI actions pinned to Node 24 runtimes (Node 20 deprecated): `checkout@v6`, `setup-go@v6`, `configure-pages@v6`, `upload-pages-artifact@v5`, `deploy-pages@v5`, `upload-artifact@v6`, `codeql-action@v4`, `golangci-lint-action@v9`

## 0.3.0 (2026-08-25) — MCP protocol era + security gate close

MCP gateway moves to the 2026-07-28 stateless protocol era; phase-5 security
gates close with go1.25.13, lint 0, govulncheck 0.

### Added
- `feat(mcp)`: speak MCP 2026-07-28 era via go-sdk v1.7.0 — stateless handshake, `server/discover`, per-request `_meta`

### Fixed
- `fix(security)`: close phase-5 gates — go1.25.13 toolchain, golangci-lint v2.13, govulncheck 0 affected, CI blocking removed
- `fix(ci)`: golangci-lint-action v7 for golangci-lint v2; smoke cleanup falls back to rm when trash is absent

## 0.2.3 (2026-08-25) — perf+eval harness (Wave 0-3 fanout)

Wave 0 baseline + Wave 1 perf/search + Wave 2 trust/drift/CLI + Wave 3 security/docs. No trust contract change.

### Added
- `scripts/bench-fts5.go` + `docs/benchmark.md` + `docs/proofs/bench-baseline*.json` — FTS5/perf baseline harness (100/1k/10k narrow vocab, temp ZBRAIN_HOME, index time/throughput/DB/heap/p50/p95/p99) — replaces `TestAskP95At100K` single point
- `docs/eval/queries.json` (50 golden: 15 single + 35 composite) + `internal/eval/eval.go` `make eval` — P@10/R@10/MRR/NDCG/MAP/gap/blocked/faith harness (brute-force ground truth, isolated ZBRAIN_HOME)
- `internal/eval/drift.go` + `docs/eval/drift.md` — McNemar delta for retrieval drift
- `internal/runtime/index_benchmark_test.go` `TestAskP50P95P99` wrapper (p50/p95/p99)
- `docs/cli-contract.md` — TE-quiet/TE-no-color skip rationale (JSON-only, zero ANSI)
- `docs/proofs/surface.txt` + `TestSurface` — 13 helps snapshot (RUBRIC 2A.2)

### Changed
- `internal/runtime/index.go` `fts5Query` — phrase `"exact"` + wildcard `foo*` + NEAR reject (was quote-each-token)
- `internal/runtime/query.go` `interleaveClaims` — RRF k=60 (was `Score=float64(i)`)
- `internal/runtime/index.go` `createIndexSchema` — `PRAGMA journal_mode=WAL` + `synchronous=NORMAL` + wal_checkpoint (WAL 1.4-3.5×: 1k 752→2700 doc/s)
- `internal/view/server.go` — `sync.Mutex` on listener/Port/URL (race fix)
- `internal/mcp/tools.go` — 1MB bounds + 5s timeout + audit log `tool/workspace/duration` (MSSS L2) + mutex log
- `trusted-memory-spec.md` — mark gateway `mcp serve`/`view`/`approval` as Shipped 2026-08-13 (was future milestone)
- `docs/README.md` — add benchmark/eval row

### Fixed
- `Makefile` `build` now produces both `dist/zbrain` (22M unstripped) and `dist/zbrain.stripped` (15M, 32% smaller, `ldflags -s -w -trimpath`)
- `workspace_boundary_test.go` fuzz for `../`, `%2e%2e`, `\0`, `//`, etc. + encoded traversal
- `transition_test.go`/`view_test.go`/`index_state_test.go` coverage push `runtime 76.2%→80.0%` `view 69.5%→92.8%`
- `cli.go` typed exit codes 0/1/2 + `cli_test.go` `TestExitCodes` 27 cases

### Perf (measured 2026-08-25 `go1.24.0 linux/amd64`)
- 1k: 1.33s 752 doc/s p50 50ms → 0.37s **2700 doc/s** p50 52ms (+259%)
- 10k: 3.17s 3155 doc/s 50MB p50 484ms (needs Phase 2 RRF tuning — target <100ms)
- Eval 1k: `P@10 1.0 R@10 0.054 MRR 1.0 NDCG 1.0 gap 0%` — no regress

### Security/CI
- `.github/workflows/test.yml` — add `golangci-lint@v1.64` + `govulncheck` + `kyber sarif` + `go-crap --fail-on 15` + SARIF upload (all warn-only)
- `kyber.toml` — `fail_on_threshold false`

## 0.1.1 (2026-08-10)

Go-native rewrite of the CLI. The pre-reset Bun/TypeScript implementation
(2.1.0 and earlier, below) was removed on 2026-07-29 and is kept for history
only.

### Added

- Go command surface: `setup`, `workspace create|current`, `evidence add`,
  `claim draft|approve|supersede|revoke`, `migrate okf`, `reindex`, `ask`,
  `version`
- Embedded runtime assets (`assets/`) extracted by `setup`; `ZBRAIN_HOME`
  override for isolated runs

### Changed

- Trust hardening: content-digest verification at approval, fail-closed
  retrieval on stale/dirty indexes, canonical claim identity binding,
  symlink-safe index paths, coordinated workspace generation
- Runtime file permissions are owner-only: `0700` directories, `0600`
  mutable metadata, `0400` immutable evidence snapshots

## 2.1.0 (2026-07-03)

### Added
- **`zbrain sync <workspace>`**: git-backed workspace sync — commit local changes, `pull --rebase`,
  push, reindex. `zbrain sync init <workspace> [--remote <url>]` turns a workspace into a git repo.
  Cross-machine consistency is git's job; advisory leases/optimistic locking remain the
  same-machine, multi-agent safety net (see README "Team setup").
- **`zbrain note add`**: fast-path write for already-trusted, first-party knowledge directly to
  the wiki, bypassing `learn`/`ingest` staging. Still conflict-checked and governed by the same
  supersede-not-overwrite lifecycle; reserve `learn`/`ingest` for material needing a human review
  step.
- **`zbrain workspace current`**: prints the resolved project→workspace binding as JSON. Replaces
  reading `~/.zbrain/projects.json` directly.
- **Session metadata wired end-to-end**: the `sessions` SQLite table (previously dead) is now
  written on every `zbrain ask` call and every MCP `recall` call (`touchSession`), and surfaced in
  `zbrain doctor`'s idle-session check.
- **`zbrain doctor --fix`**: GCs sessions idle 30+ days (`SESSION_IDLE_GC_DAYS`) before generating
  the doctor report.

### Changed
- **Project registry consolidated to SQLite (AC-P1-9).** `~/.zbrain/projects.json` is no longer
  written. On first run after upgrade, `initDb` imports any existing `projects.json` entries not
  already in SQLite, then renames the file to `projects.json.bak` (never deletes). All bundled
  skills/engine-rules assets now instruct agents to run `zbrain workspace current` instead of
  reading the file.

### Fixed
- **`zbrain sync init --remote <url>` on a workspace whose remote already has history** used to
  always `git init` an unrelated root, so the very first `sync` rebased onto the remote's history
  and conflicted immediately (reproduced end-to-end during this release's smoke test). It now
  fetches first and adopts the existing `main`/`master` branch when present, clearing the
  freshly-scaffolded starter files so they don't block the checkout. A second teammate can now
  join a shared workspace through the documented CLI flow (`workspace create` → `sync init
  --remote`) without a manual `git clone` workaround.

## 2.0.0 (2026-06-23)

### Breaking
- **Storage layout**: tier content moved from `<ws>/<tier>/` to `<ws>/wiki/<tier>/`. Evidence is structurally unindexable (C1 fix).
- **File-first writes**: notes are markdown files with YAML frontmatter; SQLite is a rebuildable cache. `rm zbrain.db && zbrain reindex` is lossless.
- **Retrieval engine**: FTS5 (BM25) replaces external `qmd` dependency. `qmd` remains selectable but is no longer the default.
- **Review→apply**: no longer silent-overwrites. `ingest apply` runs through `noteService` with conflict detection; overlapping writes without `supersedes` are refused.
- **CLI surface**: per-session context files replace shared `current-task.md`. `zbrain note {show,update,archive,forget,restore}`, `zbrain lease {acquire,release,list}`, `zbrain reindex`, `zbrain doctor`, `zbrain mcp serve` are new.
- **MCP server**: ships as a new agent-facing surface. `remember` writes to evidence pipeline only — does NOT auto-apply (the moat is preserved).

### Added
- **Memory lifecycle**: notes have a full state machine (`active → superseded → archived → forgotten → active`). Forgetting is recoverable via tombstone + `.trash/`.
- **Tombstones + .trash**: forget moves file to `.trash/<id>.md.bak`; restore reads `original_tier` / `original_path` from a sidecar tombstone.
- **Advisory write leases**: per-`(workspace, path)` with TTL auto-expiry.
- **Per-session context files**: `projects/<hash>/sessions/<sid>.md`; multiple agents no longer clobber each other.
- **`zbrain doctor`**: 8-check reconciliation (DB↔files, orphan evidence, stale review, broken links, expired leases, idle sessions, schema version, FTS5 sync).
- **`zbrain reindex`**: deterministic file→DB rebuild; disaster-recovery primitive.
- **Optimistic locking**: every mutation accepts `expectedSha`; mismatch throws `ShaMismatchError` instead of clobbering.
- **Tier-weighted ranking**: `BM25 × tier_weight` instead of hard tier sort. Decisions can outrank axioms on relevance.
- **`status='active'` filter** in retrieval: superseded/archived/forgotten structurally excluded.
- **V1→V2 layout migration**: idempotent, runs on every CLI boot via `assertRuntimeReady`.
- **MCP server (JSON-RPC 2.0 over stdio)**: 4 tools — `recall`, `remember`, `list_pending`, `get_note`.

### Changed
- `qmd` global install no longer required.
- `classifyByTier` uses path substring match (still works for `wiki/<tier>/`); explicit `tier` field in frontmatter planned for a future migration.
- Retrieval ranking multiplied by tier weight; relative order within a tier preserved.

### Removed
- `queries` table (V1 speculative; never consumed).
- `current-task.md` shared file (replaced by per-session files).
- `source.yaml` write path (restored as file in `evidence/sources/<id>/`).
- Dependency on global `qmd` install (FTS5 is default; qmd stays selectable).

### Migration
- **V1→V2 layout**: auto on next `zbrain` CLI invocation. Tier content moves from `<ws>/<tier>/` to `<ws>/wiki/<tier>/`; idempotent. Per-workspace failures log a warning, do not block the command.
- **V1 storage**: existing `evidence/sources/<id>/raw.md` is still readable. New notes use frontmatter; old applied-content files (no frontmatter) are tolerated by `readNote` (defaults to `status: active`).

### Test discipline
- Test suite restored: `bun test` exits 0 across 10 files, 70+ tests.
- CI: GitHub Actions matrix (macOS + Ubuntu) runs `bun test` + `bun run typecheck` on every push.

## 0.1.0 (pre-V2)

- V1 MVP. Per-workspaces isolation, evidence pipeline, qmd-backed BM25, tier rerank. Test suite later removed (chore commits `c057fe0`, `fa873e1`); restored in V2 Phase 00.
