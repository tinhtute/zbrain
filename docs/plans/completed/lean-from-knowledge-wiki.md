---
id: 01M910E2CAF9H9XTTGMAD3PVN1
type: plan
intake_id: 01M910E2CAMD2A0GNCDKKMXMDV
lane: high-risk
status: completed
created: 2026-12-05
updated: 2026-12-05
---

# Plan: Lean zbrain from knowledge-wiki

## Outcome
- result: zbrain first gains a measurement gate: a golden answer-outcome set plus a lean baseline. It then gets smaller: docs drift, Go-compat shims, two old MCP revisions, and three migration commands become one `zbrain upgrade`. Finally it adopts knowledge-wiki's entity, map and gap ideas (slim graph phase 1, a derived "Where to start" map, a gap ledger). The signing and fail-closed trust core does not change.
- success_signals:
  - `cargo test -p zbrain --test eval_suite` runs the golden set, and every query matches its expected status and claim ids.
  - After every cut, the McNemar gate against the committed per-query baseline shows no regression.
  - `scripts/lean-baseline.sh` reports at most 20 CLI commands (21 at lock), and production LOC (code before `#[cfg(test)]`) below the 22,499 recorded at lock, measured before R9 lands.
  - `zbrain upgrade` replaces `migrate okf` and `claim resign`, and ADR 0002's signing rules are unchanged.

## Authority and Requirements
- authority:
  - Owner decisions in the grill rounds of 2026-12-04/05: order measure → cut → add; "lean" means fewer owner steps, fewer CLI commands, less code and less docs drift; the trust core stays; LLM work stays outside the binary; batch approval goes to an ADR only; ingest waits for wave 2.
  - Reference: anthropics/claude-quickstarts `managed-agents/knowledge-wiki` (benchmark with a trap question, `wiki_lint`, entities/aliases, "Where to start" map, open questions).
  - `docs/audit/2026-11-09/03-slim-graph-design.md` (locked slim graph design); ADR 0002 (signed approvals); `docs/PROJECT.md` non-goals.
  - `docs/plans/completed/audit-hardening.md`: its open "migrate okf after key init" item moves to R7, and slim graph phase 1 moves to R9.
- requirements:
  - R1 (measure): `tests/eval_suite.rs` has a golden answer-outcome set over a committed fixture corpus that extends the existing 90-claim corpus. Each query records its expected status (`ready`/`gap`/`blocked`) and expected claim ids. The set holds at least 10 `gap` (trap) queries, 5 `blocked` queries and 5 superseded/`--as-of` queries, and any status or id mismatch fails the suite. | acceptance: `cargo test -p zbrain --test eval_suite` | source: owner decision (golden set from a synthetic fixture); the counts are tui's default; knowledge-wiki trap question.
  - R2 (measure gate): a per-query baseline (status, claim ids, rank) is committed at `docs/proofs/eval-golden-baseline.json`. A test diffs the current run against it exactly and fails on any change that is not recorded in the baseline. `ask` is deterministic, so no statistical test is needed. | acceptance: `cargo test -p zbrain --test eval_suite` | source: owner decision (cuts gated by measurement).
  - R3 (measure): `scripts/lean-baseline.sh` prints JSON with: owner steps from document to approved claim (counted from `scripts/smoke.sh`), CLI command count (from `--help`), production LOC, and docs-drift item count. The output is committed as `docs/proofs/lean-baseline.json`. | acceptance: `bash scripts/lean-baseline.sh` | source: owner decision (four lean metrics).
  - R4 (cut): docs drift is gone. `CLAUDE.md` describes the Rust CLI; `docs/proofs/surface.txt` matches `--help`; the AGENTS.md MCP revision list matches `mcp/protocol.rs`; `assets/embed.go` is removed; `docs/benchmark.md` no longer presents Go-era numbers as current. | acceptance: `rg -n 'Go-native|go build|embed.go' CLAUDE.md docs/proofs/surface.txt assets` returns nothing, and `cargo test --workspace` passes | source: owner decision; AGENTS.md "trust the executable".
  - R5 (cut): every Go-compat shim in `crates/zbrain/src` (byte-compatible formats, `*_go_json`, "port of" paths) is removed or kept with a one-line reason. External output changes only where it is documented. | acceptance: `rg -n -i 'byte-compatible|_go_json|port of' crates/zbrain/src | rg -v 'keep:'` returns nothing (it lists the shims today), `cargo test --workspace` passes, and the R2 gate is green | source: owner decision; ADR 0001 (Go oracle is history-only).
  - R6 (cut, survey first): first record the `protocolVersion` that each MCP client ní uses sends at initialize, in `docs/proofs/mcp-client-revisions.md`. The cut below goes ahead only if no client sends `2024-11-05` or `2025-03-26`; otherwise R6 closes as kept, with that evidence. Cut: `mcp serve` accepts only the `2025-06-18`, `2025-11-25` and `2026-07-28` revisions. A legacy initialize that asks for `2024-11-05` or `2025-03-26` is negotiated to `2025-11-25`, as `server.rs` already does for unknown revisions. A stateless request whose `_meta` names either revision gets the unsupported-protocol-version error. `README.md` and AGENTS.md list the new range. | acceptance: `cargo test -p zbrain --lib mcp`, and `rg -n '2024-11-05|2025-03-26' README.md AGENTS.md crates/zbrain/src/mcp` returns nothing | source: owner decision.
  - R7 (cut): `zbrain upgrade [--workspace <name>]` replaces `migrate okf` and `claim resign`. It detects which steps are needed and runs them in order: OKF migration, then the v1→v2 resign TTY batch. It lists every approved claim that is still unsigned and the command that retires it (supersede or revoke). It never signs a legacy claim. `key init` (with `--exclude` and `--recover`) is unchanged, so ADR 0002's rule that legacy claims are signed only at key init still holds. `migrate okf` and `claim resign` are gone from `--help`. | acceptance: `cargo test --workspace` (new `tests/upgrade.rs` covers a legacy claim staying unsigned and being listed) and `make smoke` | source: owner decision (one migration command; trust core unchanged); ADR 0002 amendment item 3.
  - R8 (add, ADR only): `docs/adr/0003-batch-approval.md` evaluates batch approval: one TTY confirmation over a combined digest of N drafts, with every claim still signed individually. It records the read-only `architect` review (alternatives, the strongest counterargument, the conditions that would reverse the choice). No code changes. | acceptance: `test -f docs/adr/0003-batch-approval.md`, then the owner accepts or rejects it | source: owner decision.
  - R9 (add): slim graph phase 1 per `03-slim-graph-design.md` (`zbrain.about`, `ontology/subjects.yaml` with aliases, nodes and edges from the verified scan; an unknown `about` is a warning). R1 first gains alias/subject queries that are recorded as expected failures (red); phase 1 turns them green without changing any other baseline row. | acceptance: `cargo test -p zbrain --test eval_suite` | source: slim graph design; owner decision.
  - R10 (add): `reindex` writes a derived "Where to start" map of at most 40 lines (subjects, aliases, claim counts) under the runtime `indexes/` directory, never under `wiki/`. `ask` and MCP never return it as trusted content. | acceptance: `cargo test --workspace` (snapshot test plus a trust test) | source: knowledge-wiki reader-cost layout; owner decision; the location is tui's default.
  - R11 (add): each `ask` that returns `gap` appends the query, time and workspace to a gap-ledger file with mode `0600` in the workspace control directory. The MCP audit log still never contains query text (`gateway.rs` audit test stays green). `status` reports the ledger count. It stores the query text only, never answers or session content (PROJECT.md non-goal: session transcript storage). | acceptance: `cargo test --workspace` | source: owner decision; knowledge-wiki open questions; the location and the `status` count are tui's defaults.

## Non-goals
- NG1: the ingest skill (an extractor/resolver outside the binary) moves to wave 2, after R9.
- NG2: revoke/supersede signing (ADR 0002 follow-up) is dropped from this wave by owner decision.
- NG3: knowledge-wiki's 27-run/judge/confidence-interval benchmark, cost and budget machinery, `check_run`; claim `basis`/`period` or `valid_from`/`valid_to` fields.
- NG4: any LLM call in the binary; any change to signing, the TTY ceremony or fail-closed behavior beyond R7 and the R8 ADR text.
- NG5: slim graph phases 2–3 (graph queries, viewer UI).

## Approach and Risks
- approach: measure → cut → add, run as parallel phases on the integration branch `lean-from-kw` (re-mapped 2026-12-05 for speed; the merge order still runs measure → cut → add, and `master` gets one PR at the end). The measurement gate (golden set, exact per-query baseline, lean-baseline script) lands first, so every later phase proves it changed only what it meant to. Cuts follow (docs drift, MCP revisions, Go shims, `zbrain upgrade`), and the additions (slim graph phase 1, start map, gap ledger) go last. The batch-approval ADR is paperwork and can run in parallel at any time.
- rejected alternatives:
  - Graph first, then cut: the graph would then add code onto the shims we intend to remove, and the LOC signal could not be measured cleanly.
  - McNemar/statistical gate: `ask` is deterministic, so an exact diff is stricter and simpler.
  - `upgrade` that signs legacy claims: breaks ADR 0002 amendment item 3.
- constraints:
  - Trust core unchanged. Every signing path goes through the existing TTY batch confirmation; `key init` stays the only place where legacy claims are signed.
  - No LLM or network calls in the binary; tests use temp `ZBRAIN_HOME` and `XDG_CONFIG_HOME`; deletions use `trash`.
  - R11 is a new write on the `ask` path: query text only, never answers or session content (PROJECT.md non-goal), file mode `0600`, and a failed ledger write must not change the `ask` result.
  - CLI surface changes update `docs/proofs/surface.txt`, README.md, AGENTS.md and the skill assets in `docs-surface` before `lean-from-kw` merges to `master`.
- risks:
  - The golden baseline freezes wrong behavior → each baseline row is reviewed once at creation; changing a row later needs a Progress line that names the reason.
  - Shim removal changes on-disk formats (the transition journal is byte-compatible with Go) → the old journal format stays readable; only writers change; a recovery test covers an old journal.
  - `upgrade` partially runs (OKF migration done, resign aborted at the TTY) → each step is idempotent and re-detected on the next run.
  - An MCP client still sends an old revision → R6 is gated on the survey; with no evidence, the revisions are kept.
- recovery: every phase is one branch/PR; revert the PR when its phase check or the R2 gate fails twice (escalate to the owner per docs/WORKFLOW.md).
- seams: `zbrain::query::trusted_query` and CLI `ask` (existing, used by `eval_suite.rs`); `App` CLI dispatch in `cli.rs` (existing); MCP `Server` via `MemoryTransport` (existing); `ClaimStore` lifecycle API (existing); `scripts/lean-baseline.sh` (new, read-only); `IndexStore::rebuild` for R10 (existing).

## Phases and Verification
- planning_status: planned
- topology: every phase starts from the integration branch `lean-from-kw` at t=0 in its own worktree, unless `depends_on` says otherwise. `merge_after` is merge order only. Phases merge into `lean-from-kw` one at a time; `master` gets one PR after `docs-surface` (owner's call). At most 6 agents run at once; verifiers count once their phase is done.
- integrator (tui): after each merge, rebase the next branch, then run `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && make smoke`. `docs/proofs/eval-golden-baseline.json` must not change unless the phase is meant to change it. Only the integrator regenerates `docs/proofs/lean-baseline.json`, once per merge, and commits it with that merge. Phase agents never write that file. Phase agents run narrow checks (`--lib <mod>`, one `--test`) to keep cargo builds from thrashing.
- file ownership (one writer per file): R5 shims are removed by whichever phase owns the file. `upgrade-command`: `cli.rs` dispatch arms and `lifecycle.rs`. `gap-ledger`: `query.rs`, `coordination.rs`, `paths.rs`, and `cli.rs` `run_status` only. `slim-graph-p1`: `claims.rs`, `index.rs`, `lint.rs`, and the new ontology and map modules. `cut-go-shims`: every other file the R5 rg lists. `docs-surface`: `README.md`, `AGENTS.md`, `CLAUDE.md`, `docs/proofs/surface.txt`, `docs/benchmark.md`, `assets/` text. R5 baseline at re-map: 53 matches in 21 files.
- phase_slug: `measure-gate`
  status: checked
  - story_id: 01M92CVSTDGKGYGN7H3EC8TGFM
  - goal: R1, R2, R3 | depends_on: none | merge_after: none (merges first)
  - surfaces: `crates/zbrain/tests/eval_suite.rs`, `crates/zbrain/tests/fixtures/golden/`, `docs/proofs/eval-golden-baseline.json`, `scripts/lean-baseline.sh`, `docs/proofs/lean-baseline.json` | avoided: `crates/zbrain/src/`
  - escalate_when: a golden query shows current behavior that looks wrong (record it, do not fix it in this phase)
  - wave 1:
    - T1 golden corpus and queries (owner: engineer, writes `tests/eval_suite.rs`, `tests/fixtures/golden/` only). Output: a new `eval_golden_outcome` test with at least 10 gap, 5 blocked and 5 superseded/`--as-of` queries over a committed fixture that extends the 90-claim corpus; each query asserts its status and claim ids through CLI `ask` and MCP `memory_ask`. Commit T1 on the phase branch as soon as it passes; `slim-graph-p1` starts from that commit. Check: `cargo test -p zbrain --test eval_suite eval_golden_outcome`. stop_if: a fixture needs a source change to load.
    - T2 lean-baseline script (owner: worker, writes `scripts/lean-baseline.sh`, `docs/proofs/lean-baseline.json` only). Output: JSON with owner steps from document to approved claim (parsed from `scripts/smoke.sh`), CLI command count from `--help`, production LOC (lines before `#[cfg(test)]`), and a docs-drift count (`Go-native`, `go build`, `embed.go`, MCP revision mismatches). Check: `bash scripts/lean-baseline.sh | diff - docs/proofs/lean-baseline.json`. stop_if: the counts need a hand-maintained list.
  - wave 2:
    - T3 exact per-query baseline (owner: engineer, writes `tests/eval_suite.rs`, `docs/proofs/eval-golden-baseline.json` only; depends T1). Output: the test serializes status, ids and rank per query and diffs them exactly against the committed baseline; regenerating it takes an explicit env flag. Check: `cargo test -p zbrain --test eval_suite`, plus a deliberate one-row edit to the baseline that turns the test red.
  - phase check: `cargo test --workspace && bash scripts/lean-baseline.sh | diff - docs/proofs/lean-baseline.json && cargo clippy --workspace --all-targets -- -D warnings`
- phase_slug: `cut-go-shims`
  status: checked
  - story_id: 01M92CVSTD6A68J52X24W4SN73
  - goal: R5 (files it owns) | depends_on: none | merge_after: measure-gate
  - surfaces: `view.rs`, `campaign.rs`, `eval.rs`, `embedder.rs`, `search.rs`, `trust.rs`, `approval.rs`, `term.rs`, `evidence.rs`, `manifest.rs`, `transition.rs`, `index_state.rs`, `mcp/transport.rs` (40 matches) | avoided: files owned by other phases, signing format, digest computation, OKF claim format
  - escalate_when: removing a shim would change a digest, a signature input or the on-disk claim/evidence format
  - wave 1:
    - T1 `view.rs` and the other owned files (owner: engineer, writes the surfaces above only). Output: each match removed or annotated `keep: <reason>`; Go-shaped JSON helpers in `view.rs` removed; the transition journal keeps reading the old format, with a recovery test over an old journal. Check: `cargo test -p zbrain --lib`.
  - phase check: `rg -n -i 'byte-compatible|_go_json|port of' <owned files> | rg -v 'keep:'` returns nothing; after merge, the golden baseline is unchanged
- phase_slug: `upgrade-command`
  status: checked
  - story_id: 01M92CVSTDC5XAVYM1BP5CCQKX
  - goal: R7, R5 (`cli.rs`, `lifecycle.rs`) | depends_on: none | merge_after: measure-gate
  - surfaces: `cli.rs` dispatch arms, `lifecycle.rs`, `tests/upgrade.rs`, `scripts/smoke.sh` | avoided: `signing.rs`, `approval.rs` signing logic, `key init`, `cli.rs` `run_status`, all docs (`docs-surface` owns them)
  - escalate_when: any path in `upgrade` would sign a claim without a valid v1 signature
  - wave 1:
    - T1 red tests (owner: engineer, writes `tests/upgrade.rs` only). Output: tests for an OKF-legacy workspace migrated by `upgrade`; a v1 claim resigned to v2 through the TTY batch; a legacy unsigned approved claim left unsigned and listed with its supersede/revoke command; a second `upgrade` run being a no-op. Check: `cargo test -p zbrain --test upgrade` fails before T2.
  - wave 2:
    - T2 implement `upgrade` (same engineer, writes `cli.rs` dispatch, `lifecycle.rs`, `scripts/smoke.sh` only; depends T1). Output: `upgrade` dispatches to the existing migrate and resign code; the `migrate` and `claim resign` dispatch arms are removed; smoke uses `upgrade`; R5 matches in the owned files are removed or kept. Check: `cargo test -p zbrain --test upgrade && cargo run -q -p zbrain -- --help | rg -n 'migrate okf|claim resign'` returns nothing.
  - phase check: `cargo test --workspace && make smoke` (CLI count 20 in the integrator's lean-baseline)
- phase_slug: `gap-ledger`
  status: checked
  - story_id: 01M92CVSTD1N81HCP91FSVP75N
  - goal: R11, R5 (`query.rs`, `coordination.rs`, `paths.rs`) | depends_on: none | merge_after: measure-gate
  - surfaces: `query.rs` (post-result hook), `coordination.rs` control directory, `paths.rs`, `cli.rs` `run_status` only, `mcp/gateway.rs` (`memory_status`) | avoided: MCP audit log content, `cli.rs` dispatch
  - escalate_when: a test needs the answer or claim content stored in the ledger
  - wave 1:
    - T1 red tests (owner: engineer, writes tests only). Output: a gap query appends exactly one line (query, time, workspace), mode `0600`; a ready/blocked query appends nothing; an unwritable ledger leaves the `ask` result unchanged; the audit-log test stays green; `status` shows the count. Check: the new tests fail before T2.
  - wave 2:
    - T2 implement (same engineer; depends T1). Output: the ledger plus R5 cleanup in the owned files. Check: `cargo test -p zbrain --lib query coordination paths` and the new tests.
  - phase check: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings`
- phase_slug: `slim-graph-p1`
  status: checked
  - story_id: 01M92CVSTDHH5R1RRBSE65MRD1
  - goal: R9, R10, R5 (`claims.rs`, `index.rs`, `lint.rs`) | depends_on: measure-gate T1 commit (branches from it) | merge_after: measure-gate, cut-go-shims, upgrade-command, gap-ledger
  - surfaces: `claims.rs` (parse `zbrain.about`), `index.rs` (nodes/edges from the verified scan; map written at rebuild), `lint.rs` (unknown-`about` warning), the new `ontology/subjects.yaml` loader and map renderer modules, `tests/eval_suite.rs` golden rows, `tests/fixtures/golden/` | avoided: signing, digest inputs, query ranking, `paths.rs` (the map path comes from the existing index path helpers), `wiki/`, query result assembly
  - escalate_when: `about` would need to enter the digest or the signed message; the map would need to be readable through `ask` or MCP; the map needs a new `paths.rs` helper
  - wave 1:
    - T1 red alias/subject golden rows (owner: engineer, writes `tests/eval_suite.rs`, `tests/fixtures/golden/` only). Output: new rows recorded as expected-fail. Check: `cargo test -p zbrain --test eval_suite` passes with those rows marked expected-fail.
  - wave 2:
    - T2 parse and load (same engineer, writes `claims.rs`, the ontology loader, `lint.rs` only; depends T1). Check: `cargo test -p zbrain --lib claims lint`.
  - wave 3:
    - T3 graph tables from the verified scan (same engineer, writes `index.rs` only; depends T2). Check: `cargo test -p zbrain --lib index`.
    - T4 start map (same engineer, writes the map renderer module, `index.rs` rebuild hook, tests; depends T2). Output: snapshot and trust tests first, then the renderer; `reindex` writes at most 40 lines at `indexes/<workspace>.map.md` with mode `0600`; `ask`/`memory_ask` never return it. Check: `cargo test -p zbrain --lib index` and the new tests.
  - phase check: `cargo test --workspace && cargo test -p zbrain --test eval_suite` (expected-fail rows flipped to pass; the integrator regenerates the golden baseline only for those rows) `&& make smoke`
- phase_slug: `mcp-revisions`
  status: checked
  - story_id: 01M92CVSTDGEEHRHZ1G88H3P2T
  - goal: R6 | depends_on: none (T1 starts at t=0) | merge_after: measure-gate
  - surfaces: `docs/proofs/mcp-client-revisions.md`, `crates/zbrain/src/mcp/protocol.rs`, `crates/zbrain/src/mcp/server.rs` tests | avoided: trust, signing, query code, all docs (`docs-surface` owns them)
  - escalate_when: the survey shows a client that sends `2024-11-05` or `2025-03-26`
  - wave 1:
    - T1 MCP client survey (owner: tui + ní, writes `docs/proofs/mcp-client-revisions.md` only). Output: for each client ní uses, the `protocolVersion` in its initialize frame, captured by temporarily wrapping the client's MCP command as `tee` into a scratch file before `zbrain mcp serve`. Check: `test -s docs/proofs/mcp-client-revisions.md`. If the survey is not back when the other phases merge, this phase leaves the train and the revisions stay.
  - wave 2:
    - T2 cut old revisions (owner: engineer, writes `mcp/protocol.rs`, `mcp/server.rs` tests only; depends T1, and runs only if T1 found no client on an old revision). Output: `SUPPORTED_PROTOCOL_VERSIONS` has 3 entries; a legacy initialize with an old revision negotiates to `2025-11-25`; a stateless `_meta` with an old revision gets the unsupported error. Check: `cargo test -p zbrain --lib mcp` and `rg -n '2024-11-05|2025-03-26' crates/zbrain/src/mcp` returns nothing.
  - phase check: `cargo test --workspace`
- phase_slug: `batch-approval-adr`
  status: done
  - story_id: 01M92CVSTDA64MMKWSC5RFEDWY
  - goal: R8 | depends_on: none | merge_after: none
  - surfaces: `docs/adr/0003-batch-approval.md` | avoided: all code
  - escalate_when: always ends with the owner's accept/reject
  - wave 1:
    - T1 architect review (owner: architect agent, writes nothing). Output: alternatives, the strongest counterargument, reversal conditions for a combined-digest confirmation over N drafts with per-claim signatures. Check: report returned.
  - wave 2:
    - T2 write the ADR (owner: tui, writes the ADR only; depends T1). Check: `test -f docs/adr/0003-batch-approval.md`, then the owner decision is recorded in `## Decisions`.
  - phase check: `test -f docs/adr/0003-batch-approval.md && git diff --check`
- phase_slug: `docs-surface`
  status: checked
  - story_id: 01M92CVSTDXRZ8RQ20W9NW26FK
  - goal: R4, plus the docs for R6, R7, R10 and R11 | depends_on: none (the R4 drift edits start at t=0) | merge_after: every other phase (merges last)
  - surfaces: `CLAUDE.md`, `AGENTS.md`, `README.md`, `docs/proofs/surface.txt`, `docs/benchmark.md`, `assets/embed.go`, `assets/` skill text naming the old commands | avoided: all code
  - escalate_when: the docs and `--help` disagree in a way that needs a code change
  - wave 1:
    - T1 docs drift (owner: worker, writes the surfaces above and removes `assets/embed.go` with `trash`). Output: CLAUDE.md describes the Rust CLI; the Go-era benchmark is marked historical. Check: `rg -n 'Go-native|go build|embed.go' CLAUDE.md docs/proofs/surface.txt assets` returns nothing.
  - wave 2:
    - T2 surface sync after the last code merge (same worker; depends on every code phase being merged). Output: `surface.txt` matches `--help`; README/AGENTS/assets name `zbrain upgrade` instead of `migrate okf`/`claim resign`, list the MCP revisions that remain, and describe the map and the gap ledger. Check: `rg -n 'zbrain upgrade' docs/proofs/surface.txt` matches, `rg -n 'migrate okf|claim resign' README.md AGENTS.md assets` returns nothing, and if R6 landed then `rg -n '2024-11-05|2025-03-26' README.md AGENTS.md` returns nothing.
  - phase check: `make smoke && bash scripts/lean-baseline.sh | diff - docs/proofs/lean-baseline.json && git diff --check`

## Progress
- 2026-12-05T07:01Z swarm t=0 dispatched from lean-from-kw @ a039e78. Each writer has a worktree under /Users/tinhtute/Lab/zbrain-wt/<unit>:
  - measure-gate T1: engineer (opus), branch lean/measure-gate
  - measure-gate T2: worker (sonnet), branch lean/measure-baseline
  - cut-go-shims: engineer (opus), branch lean/cut-go-shims
  - upgrade-command: engineer (opus), branch lean/upgrade-command
  - gap-ledger: engineer (opus), branch lean/gap-ledger
  - batch-approval-adr T1: architect, read-only
  - Held for tui after the merge: the `run_status` gap count in `cli.rs`.
- 2026-12-05 measure-gate T2 accepted and fast-forwarded into lean-from-kw @ 74008f8. Worker (sonnet), branch lean/measure-baseline. Verified by tui: the script output matches docs/proofs/lean-baseline.json, and only the 2 files in scope changed. Baseline values: cli 14, drift 5, owner_steps 3, loc 22467. Note: the drift MCP check counts every YYYY-MM-DD in README/AGENTS. The plan's "CLI count 20" for upgrade-command is wrong: the script counts top-level commands, so the target after upgrade is 14.
- 2026-12-05 gap-ledger accepted by tui and held for the merge train (waits for measure-gate). Engineer (opus), branch lean/gap-ledger @ 64af5e5 (red tests at 1c99eb6). Re-run by tui in the worktree: gap_ledger 6/6, lib 427/427. Diff stays inside scope (coordination, query, paths, gateway memory_status, tests/gap_ledger.rs). Ledger file: `<ws>/.zbrain/gap-ledger.jsonl`, created 0600 with O_NOFOLLOW. Held for tui: `run_status` should call `coordination::gap_ledger_count`, emit 0 on error, and put the key last, the same as MCP.
- 2026-12-05 measure-gate T1 accepted, lean/measure-gate @ 51e15e2. 31 queries (13 gap, 6 blocked, 12 superseded/as-of) rebuilt from the Go 90-claim spec in tests/fixtures/golden/golden.json. Re-run by tui: eval_suite 7/7. Two rows look wrong and are asserted as current behavior: (1) asof-chain-middle, where the middle link of a v1→v2→v3 chain returns gap under --as-of (match_temporal_claim); (2) a query that hits only the target of a one-way conflict answers ready. Sent T3 to the same engineer. slim-graph-p1 waits for T3 because both write eval_suite.rs (one writer per file).
- 2026-12-05 docs-surface T1 dispatched: worker (sonnet), lean/docs-surface from f1792af.
- 2026-12-05 cut-go-shims accepted by tui and held for the merge train. Engineer (opus), lean/cut-go-shims @ 18aa659. Re-run by tui: lib 427/427, signed_approvals 21, trust_surfaces 13. Diff stays inside the 13 owned files. 40/40 matches removed, 0 kept. Owned production LOC went from 7336 to 7195. Changes visible outside: /api/claims with spans now emits valid JSON (it was missing a comma, a bug fix), \b and \f escapes are short, and journal base64 decoding is stricter (padded only). The docs-surface T2 changelog/docs must cover these.
- 2026-12-05 upgrade-command reported BLOCKED (scope) at 9a9eda7. Three signed_approvals.rs tests still drive `claim resign`. tui widened its scope to signed_approvals.rs plus signing.rs comments, and accepted two deviations: the doctor hint and the key-init help now name `upgrade`. Free re-brief 1 of 2.
- 2026-12-05 docs-surface T1 accepted and held; it merges last. Worker (sonnet), lean/docs-surface @ 3ee95ab. Diff covers exactly 5 files; embed.go removed with trash; drift count is 0; smoke passed. Held for tui after the merges: stale embed.go comments in assets.rs (lines 10-11 and 113) and the /embed.go 404 test name in view.rs:980.
- 2026-12-05 upgrade-command round 2 accepted. lean/upgrade-command @ 2955b78; it was re-run green (signed_approvals 21, upgrade 9, smoke OK). Diff covers 6 files and stays in its widened scope. Open items: `--exclude` is gone; a v1 claim copied from another workspace re-prompts on every `upgrade` run.
- 2026-12-05 slim-graph-p1 dispatched: engineer (opus), lean/slim-graph from cc5af47 (measure-gate merged), T1→T4.
- 2026-12-05 merge train: gap-ledger (f57d018), cut-go-shims (3db9d41) and upgrade-command (0e2af67) merged one at a time. After each merge, fmt, `cargo test --workspace` (18 targets, exact golden baseline unchanged), clippy and `make smoke` were green.
- 2026-12-05 tui integrator edits: CLI `status` now emits `gap_ledger_count` as its last key (new test cli_status_reports_gap_ledger_count_last). The assets.rs embed.go comments are rewritten and the dead `.go` skip removed. The view.rs `escape_html_matches_go_oracle` test is renamed. The `/embed.go` 404 probe in view.rs:922 stays, because it is still a valid not-served path.
- 2026-12-05 lean-baseline after the three merges: cli 14, drift 5, owner steps 3, production LOC 22,512, up from 22,467. That is above the R-text ceiling of 22,499 ("before R9 lands"). upgrade (+lifecycle) and gap-ledger added more than cut-go-shims removed (−141). Owner decision needed: more cuts or a re-stated LOC target.
- 2026-12-05 verifiers (sonnet) on the merged branches. upgrade-command: CONFIRMED with requests. tui added a garbage-signature upgrade test (5a9e82c). The printed `--title` for a title starting with `--` fails, which is a parse_flags limit that predates this branch and is left as is. The JSON nests the migration summary under `migration`. cut-go-shims: CONFIRMED with 40/40 removed and trust core unchanged. Go mentions the R5 regex does not match remain in term/search/evidence/transport/eval/approval and are an optional follow-up.
- 2026-12-05 slim-graph-p1 PASS (engineer opus, lean/slim-graph @ f9ef52a). It went through T1→T4 plus a fix. Owner-side default B: registry problems are advisory lint warnings, colliding aliases are dropped on every side, an unparseable file means an empty registry, and drops only move answers toward gap (test colliding_alias_query_is_gap). Merged by tui with one semantic-conflict fix: `about` added to view.rs full_api_claim. The golden baseline was regenerated for exactly the 5 new ids (alias-subject-ready, alias-normalized-about, subject-slug-ready, alias-draft-only-gap, alias-unused-subject-gap): 63 lines added, 0 changed. GOLDEN_BASELINE_PENDING is emptied, and tui showed that the lingering guard fails when an id stays pending. Full check green (19 targets, clippy, smoke). lean-baseline after R9: production LOC 23,054 (R9 adds ~540).
- 2026-12-05 slim-graph verifier (sonnet): APPROVE_WITH_REQUESTS, 4 items. (1) `zbrain.about` is outside the digest and the signature: kept by the owner (see Decisions). (2) A registry edit did not stale the index. Fixed by tui in 9a61e31: `ontology/subjects.yaml` is a trust input when it is a regular file, and the freshness check compares registry presence, so an edit, deletion or creation fails closed until reindex (tests registry_edit_makes_the_index_stale and registry_created_after_index_makes_it_stale). (3) `doctor` exits 2 on the new registry lint warnings: kept, because AGENTS.md already says doctor exits 2 on domain findings. (4) The index `user_version` was not bumped: no change, since the index is disposable and the manifest mismatch already forces a reindex. Full check green after the fix. A one-off failure of `signing::tests::revoked_key_rejects_every_claim_it_signed` did not reproduce in 4 more lib runs. lean-baseline: production LOC 23,089.
- 2026-12-05 docs-surface T2 merged last (worker sonnet, lean/docs-surface @ 067c1b4; merge clean). tui integrator edits: README and CHANGELOG now say that `zbrain.about` is unsigned and that registry edits fail closed until reindex. The site's "Go-native" labels became "Rust-native". `docs/cli-contract.md` §6 keeps its historical Go verification block. Full check green. lean-baseline: cli 14, drift 0, owner steps 3, production LOC 23,089. All swarm agents are finished. Still open for the owner: the LOC target (23,089 vs 22,499) and the R6 MCP revision survey (mcp-revisions stays planned).
- 2026-12-05 mcp-revisions done by tui; T1 survey skipped by owner decision. Tests first: 4 red (negotiation, discover list, retired handshake, schema 3 rejected), then green. `SUPPORTED_PROTOCOL_VERSIONS` has 3 entries, and a legacy initialize asking for `2024-11-05`/`2025-03-26` negotiates to `2025-11-25`. Deviation from the R6 text: a `_meta` version older than `2026-07-28` already took the legacy path (`protocol.rs` validate_request_meta, SEP-2575), so no stateless request can name a retired revision and there is no new -32022 case. The R6 rg still matches inside `crates/zbrain/src/mcp`, but only in the retirement tests and one doc comment. Index schema bumped to 4 (owner overrode tui's default). Worktrees and the 7 `lean/*` branches were removed with `git worktree remove` and `git branch -d` (all clean and merged). Full check green; lean-baseline: cli 14, drift 0, owner steps 3, production LOC 23,086.

## Decisions
- 2026-12-05 (owner, before any phase started): re-mapped for speed. Every phase starts from `lean-from-kw` at t=0, and `depends_on` became merge order. `slim-graph-p1` waits only for the measure-gate T1 commit. `start-map` was folded into `slim-graph-p1` as T4. `cut-drift-mcp` was split: R4 moved to `docs-surface` (merges last) and R6 moved to `mcp-revisions`. Shim cleanup is assigned by file owner. At most 6 agents run at once. Phase definitions were rewritten because none had started.
- 2026-12-05 (owner): ADR 0003 accepts option C. The existing per-item batch challenge gets wired; there is no combined-suffix batch. Preconditions: batch apply validates before it consumes the token, and approve rejects demoted drafts. Implementation goes to a later plan.

- 2026-12-05 (owner): `zbrain.about` stays outside the digest and the signature and can be edited in place. The owner accepts the retrieval-steering risk.
- 2026-12-05 (owner): LOC target re-baselined. The pre-R9 result of 22,512 against 22,499 counts as a near-miss (+13). The new ceiling is 23,089, so future work may only lower it.
- 2026-12-05 (owner): R6 cut without the client survey. Risk accepted: a client on `2024-11-05`/`2025-03-26` is negotiated to `2025-11-25`.
- 2026-12-05 (owner): `doctor` keeps exiting 2 on registry lint warnings; the index schema is bumped to 4.
- 2026-12-05 (owner): remove the merged worktrees and `lean/*` branches.

## Validation
- 2026-12-05 lean-from-kw after the full merge train: `cargo fmt --check`, `cargo test --workspace --no-fail-fast` (all targets, golden baseline exact), `cargo clippy -D warnings`, `make smoke` and `git diff --check` are green. lean-baseline: cli 14, drift 0, owner steps 3, production LOC 23,089. Registry freshness covers edit, creation and deletion, and a symlinked registry is ignored (slim_graph 13/13).

## Current State and Next Action
- active_phase: none
- planning_status: planned
- lifecycle_status: completed (every phase checked or done; R8 implementation goes to a later plan)
- blockers: none
- open_items: harness-improvement-trust-inputs.md awaits a fresh rerun; `claims::tests::fixture_legacy_claim_parses` fails with NotFound (claims.rs:2701) when 4 lib test binaries run at once (24/24 stress panics; serial runs pass); the signing flake did not reproduce in 3000 direct runs
- exact_next_action: owner reviews and merges the `lean-from-kw` → `master` PR; R8 (ADR 0003 option C) goes to a new plan
