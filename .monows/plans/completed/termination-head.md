---
zhrn-plan: 1
lane: high-risk
base: 1847fee31d62355bb2d0fe003dbb6582555a1655 rc=101
phase: revoke-tracer
phase: trust-input
after: trust-input revoke-tracer
phase: seed
after: seed trust-input
phase: docs-gate
after: docs-gate seed
p: revoke-tracer 1 unit,integration	cargo test -p zbrain --test termination_head && cargo test -p zbrain --lib termination && cargo test -p zbrain --test asof_verification --test signed_approvals --test upgrade
p: trust-input 1 integration	cargo test -p zbrain --test termination_head head_ && cargo test -p zbrain --test slim_graph --test trust_surfaces --test mcp_stale_and_legacy
p: seed 1 integration	cargo test -p zbrain --test termination_head seed_ && cargo test -p zbrain --test upgrade --test approve_ceremony
p: docs-gate 1 output,unit,integration	cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check && make smoke && git diff --check
p: revoke-tracer 2 unit,integration	cargo test -p zbrain --test termination_head && cargo test -p zbrain --lib && cargo test -p zbrain --test asof_verification --test signed_approvals --test upgrade --test eval_suite --test w2t2_capture --test slim_graph
p: trust-input 2 integration	cargo test -p zbrain --test termination_head head_live_ && cargo test -p zbrain --test slim_graph --test trust_surfaces --test mcp_stale_and_legacy --test conflict_scope
p: revoke-tracer 3 unit,integration	cargo test --workspace
p: trust-input 3 integration	cargo test --workspace
p: seed 2 integration	cargo test --workspace
v: revoke-tracer 1 APPROVE_WITH_REQUESTS full independent claude-opus-5-5 970fc46d2b832393f64c55ed476bf4e3816de47a 0e1f1dd2558b
v: trust-input 1 APPROVE_WITH_REQUESTS full independent claude-opus-5-5 62091b388c68b1360dbb17d9c08cff714405bf72 c4084f4d289e
v: seed 1 APPROVE_WITH_REQUESTS full independent claude-opus-5-5 994cf434181d4bfd4179314ae1e3e668451544c7 c4084f4d289e
v: docs-gate 1 APPROVE_WITH_REQUESTS full independent claude-opus-5-5 62e86b834f08485cef69f33a13b2e8c3db6a75d3 7f4a3f916b84
close: b12a62591ea0a42eed5f845104e1440b71139102
---
---
status: completed
lane: high-risk
---
# Signed termination head for revoke and supersede

## Goal
- outcome: a writer who can edit files inside `ZBRAIN_HOME` (claims, the set and the index) but cannot use the owner key can no longer bring a revoked or superseded claim back into trusted results. That covers both moving a terminal transition's `at` into the future (F1) and deleting the terminal transition while setting `status: approved` (F2). Every termination is appended to a per-workspace set and advances an owner-signed head that lives in the key dir. Every trust path checks claims against that set.
- success_signal: the naive F1 and F2 repro tests fail on `master` (the terminated claim is served as `ready`) and pass after the change. The combined attacks (claim plus set plus index edited) fail closed. `cargo test --workspace`, clippy `-D warnings`, `cargo fmt --check` and `make smoke` are green, and bench p95 stays under 2s.
- actors: the owner, who runs `claim revoke`, `claim approve` of a successor, `approval grant`/`apply`, `upgrade`, `key init` and `workspace create`; agents that read through `ask` and MCP `memory_ask` (with and without `as_of`); and anyone with T2 write access to `ZBRAIN_HOME` (the threat).
- authority:
  - `docs/adr/0002-signed-approvals.md` Decision 3 makes revoke/supersede signing a follow-up.
  - Owner decisions on 2026-12-06, first round:
    - the signed head lives outside `ZBRAIN_HOME` (B');
    - revoke requires the owner key;
    - rows that are already terminated are seeded through a TTY ceremony.
  - Owner decisions on 2026-12-06, second round (after the verifier review):
    - terminations are recorded at commit time;
    - every read path checks the set;
    - only `workspace create` writes an empty head;
    - crash recovery uses an intent file in the key dir;
    - the head path is keyed by a hash of `runtime_dir`, and rotating the key re-signs the heads.
  - Architect and verifier reports, 2026-12-06:
    - `query.rs:555-656`, `792`;
    - `lifecycle.rs:228-262`, `633`;
    - `approval.rs:1291-1310`, `1395-1403`;
    - `signing.rs:646`;
    - `mcp/gateway.rs:268`.
  - The AGENTS.md trust-input rule.
- requirements:
  - R1: `ask --as-of` at the current time (CLI and MCP `memory_ask` `as_of`) does not return a terminated claim as `ready` after its transition `at` has been edited into the future. If a terminated claim has no set entry, `--as-of` returns `gap`. | acceptance: `cargo test -p zbrain --test termination_head -- f1_` | source: architect F1, verifier 6
  - R2: a claim whose terminal transition was deleted and whose `status` was reset to `approved` is not served. That holds even when the writer also removes its set line or rebuilds the index. | acceptance: `cargo test -p zbrain --test termination_head -- f2_` | source: architect F2, verifier 1
  - R3: the termination is recorded inside the commit that terminates the claim: `commit_revoke_unlocked`, and `commit_approve_unlocked` when it supersedes, which covers CLI approve, MCP `apply` and batch apply.
    - Write order is intent → set → head → canonical/journal.
    - A missing or loose key fails closed with no file change.
    - Each terminated claim gets its own intent → line → head cycle, including each entry of a multi-supersede.
    - A re-run with a duplicate id leaves the set and head unchanged and still completes the canonical write.
    - | acceptance: `cargo test -p zbrain --test termination_lifecycle` | source: owner decision "revoke requires the key", verifier 2–3
  - R4: `reindex` and every read path check the set against the live head and reject an `approved` claim whose id is in the set (any digest; the entry's digest is informational). The read paths are `ask`, `--as-of`, `status`, the viewer, MCP, each `--include` workspace, and support/conflict closure. A set or head that does not match fails closed, and `doctor` names it. The set file is a trust input: editing, creating or deleting it makes `ask` fail closed. | acceptance: `cargo test -p zbrain --test termination_head -- reindex_ read_ trust_input_ head_live_` | source: AGENTS.md trust-input rule, verifier 1
  - R5: `zbrain upgrade` (and `key init`) seed a workspace in a TTY ceremony that shows the last 16 hex of the set digest.
    - The seed covers every terminated claim, plus every approved claim listed in the `supersedes` of a signed, approved successor. For the latter, the entry's `at` is the successor's signed `verified.at`.
    - Any `at` later than the seed time is clamped to the seed time.
    - A workspace whose head already verifies is skipped, so a second `upgrade` is a no-op. Re-seeding over a head that does not verify is refused.
    - Until a workspace is seeded, commits that terminate a claim refuse, and `doctor` names the workspace. A plain approve with no supersede is still allowed.
    - | acceptance: `cargo test -p zbrain --test termination_head -- seed_` | source: owner decision "seed via ceremony", verifier 5 and 7
  - R6: the head lifecycle.
    - `workspace create` makes the directory first and signs an empty head last, when the key is present. A re-run that finds a verified empty head accepts it, and a non-empty head for that name is refused (NG8).
    - The head lives at `{key_dir}/heads/{runtime_hash}/{workspace}.yaml`, where `runtime_hash` is the sha256 of the realpath of `runtime_dir`, and it carries `signed_at`.
    - An interrupted write is resolved by the next lifecycle command, which holds the workspace lock, and only from the intent file in the key dir. A line that matches the intent is accepted. An intent with no matching set line is discarded. Readers fail closed while an intent is pending.
    - `key init --recover` first verifies each old head (with the retired key) and its set digest, then re-signs it under the new key.
    - | acceptance: `cargo test -p zbrain --test termination_lifecycle -- head_ intent_ rotate_` | source: owner decisions, second round; verifier 4, 8 and 9
  - R7: an ADR 0002 amendment, AGENTS.md, `trusted-memory-spec.md` and CHANGELOG each describe the termination head. | acceptance: `for f in docs/adr/0002-signed-approvals.md AGENTS.md trusted-memory-spec.md CHANGELOG.md; do rg -q 'termination head' $f || exit 1; done` | source: ADR 0002 Decision 3
  - R8: the full gate passes and bench p95 stays under 2s. | acceptance: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check && make smoke && make bench` | source: `.monows/PROJECT.md`
- non-goals:
  - NG1: protecting against rollback of the key dir itself. The key dir is the trust root.
  - NG2: F3. A forged revoke that suppresses a claim is equivalent to deleting its file and stays accepted.
  - NG3: making legacy terminated rows answer under `--as-of`. Seeding blocks resurrection but does not re-sign them.
  - NG4: syncing the head across several devices.
  - NG5: signing the transition body (A/C/D designs).
  - NG6: closing F2 on reads in a workspace that has not been seeded yet. That is the TOFU window, and `doctor` names it.
  - NG8: re-creating a workspace whose head is non-empty, and heads signed by a revoked key (no CLI path marks a key revoked). Both fail closed, and recovery is manual.
  - NG7: phases 1–2 on an unreleased branch lock terminating commits in legacy workspaces until phase 3 (seed) lands. Combined attacks are closed only from phase 2: claim, set and index edited together, and, on paths that skip the index (status, the viewer, MCP read), a restored claim with the set emptied or deleted.

## Phases and Verification
- approach: add a new module `crates/zbrain/src/termination.rs` that owns three files.
  - **Set:** an append-only termination set per workspace at `{workspace}/lifecycle/terminations.jsonl` (`0600`). Each line is one entry: `{workspace, id, digest, kind, at, by}`.
  - **Head:** a constant-size head at `{key_dir}/heads/{runtime_hash}/{workspace}.yaml` (`0600`). It holds `{schema: zbrain.termination-head/v1, workspace, counter, set_digest, signed_at, key_id, sig}`, signed with the owner key under the domain `zbrain.termination/v1`.
  - **Intent:** a file `{workspace}.pending` beside the head that holds the hash of the line about to be appended.
  - **Recording:** the termination is recorded inside the `commit_*` functions of `lifecycle.rs`, so every path that terminates a claim gets it.
  - **Checking:** `reindex` and every read path check set membership against the live head. `--as-of` takes the termination time from the set entry.
  - **Rejected alternative: signing the transition body (A/C/D).** It changes the claim digest and the OKF format, and it does not block F2, because deleting a signed transition leaves nothing to verify.
- risks:
  - **Crash partway through a write.** Recovery accepts only a line whose hash matches the intent file. T2 cannot write that file, so recovery needs no TTY. Any other mismatch fails closed, and `doctor` names it.
  - **A crash after the head write but before the canonical write** leaves the claim `approved` while it is already in the set. That fails closed, and re-running the command is idempotent.
  - **`claim revoke` now needs the key, which breaks existing users.** The error names `zbrain key init`, and the CHANGELOG flags the change.
  - **Existing workspaces must be seeded before any terminating commit works.** Reads keep their legacy behavior plus a `doctor` finding (NG6). Phases 1–2 lock these commits until seed lands (NG7).
  - **The head lies outside the manifest.** The trust-input rule covers the set file through the manifest. The live head check on every read (phase 2) replaces manifest coverage for the head.
  - **A drifting `runtime_dir` path would make the head "vanish" and silently switch off protection.** The hash uses the realpath, and a symlinked `ZBRAIN_HOME` test covers it.
  - **The index schema goes from 5 to 6.** An old index fails closed and needs `reindex`.
  - **Stop condition:** if the live head check pushes bench p95 past 2s, stop and ask the owner.
- seams:
  - Existing CLI: `claim revoke`, `claim approve`, `approval grant`, `reindex`, `ask --as-of`, `status`, `doctor`, `upgrade`, `key init`, `workspace create`.
  - MCP: `memory_ask` (`as_of`) and `claim_lifecycle apply`.
  - New seam, confirmed by the owner on 2026-12-06: the `termination.rs` API and the three file formats above.
- phase_slug: `revoke-tracer`
  status: done
  - goal: R1, R2, R3, R4 (reindex and set membership) | depends_on: none
  - surfaces: `termination.rs` (new), `signing.rs`, `lifecycle.rs`, `transition.rs`, `approval.rs`, `workspace.rs`, `cli.rs`, `index.rs`, `manifest.rs`, `index_state.rs`, `query.rs`, `trust.rs`, `mcp/gateway.rs` (as_of only), `tests/termination_head.rs` and `tests/termination_lifecycle.rs` (both new) | avoided: `view.rs`, the upgrade ceremony, docs
  - escalate_when: rejecting by `(id, digest)` would also reject a legitimate claim, or F1 cannot be closed without changing the OKF claim format.
  - wave 1:
    - T1 Write the naive repro tests, which use the existing CLI and MCP: `f1_revoke_future_at`, `f1_supersede_future_at`, `f1_mcp_as_of`, `f2_revoke_resurrect` and `f2_supersede_resurrect` (engineer, writes `crates/zbrain/tests/termination_head.rs` only). Output: all five compile and FAIL on their asserts on the current code, and the red output is recorded in `## Log`. Check: `for t in f1_revoke_future_at f1_supersede_future_at f1_mcp_as_of f2_revoke_resurrect f2_supersede_resurrect; do ! cargo test -p zbrain --test termination_head -- --exact $t || exit 1; done` (each test must fail). stop_if: any of them passes on master.
    - T2 Write `termination.rs`.
      - Covers the set, the head with `signed_at`, the `runtime_hash` path, the intent file, Ed25519 sign/verify, and placement and mode checks.
      - Unit tests use a key dir per test and cover: the round trip, a tampered set, a tampered head, a wrong key, loose modes, and intent recovery that accepts only the matching line.
      - Owner: engineer. Writes `crates/zbrain/src/termination.rs`, `lib.rs` and `signing.rs` only.
      - Check: `cargo test -p zbrain --lib termination`.
      - stop_if: `KeyStore` needs a public API change beyond one accessor.
  - wave 2 (after T2):
    - T3 Record terminations in `commit_revoke_unlocked`, and in `commit_approve_unlocked` when it supersedes.
      - Write order is intent → set → head → canonical/journal.
      - A missing or loose key fails closed with no file change, and a duplicate id changes nothing.
      - Commits that terminate a claim refuse in an unseeded workspace; a plain approve is still allowed. `workspace create` signs an empty head when the key is present, makes the directory first and signs the head last, accepts a verified empty head on a re-run, and refuses a non-empty one (tests `head_create_*`).
      - The next lifecycle command resolves a pending intent under the workspace lock: a matching line is accepted, and an intent with no line is discarded. Each entry of a multi-supersede runs its own intent → line → head cycle (tests `intent_*`, including `intent_multi_supersede_crash`).
      - A re-run with a duplicate id leaves the set and head unchanged and completes the canonical write (test `head_crash_after_head_rerun_completes`).
      - Existing fixtures that terminate a claim in a workspace with no head must run `key init` before they create the workspace.
      - Update the help text for revoke.
      - Tests `lifecycle_*` and `head_*` cover CLI revoke, CLI approve of a successor, MCP apply and batch apply.
      - Owner: engineer. Writes `lifecycle.rs`, `transition.rs`, `approval.rs`, `workspace.rs`, `cli.rs`, `termination.rs`, `tests/termination_lifecycle.rs`, and the fixture setup in `tests/asof_verification.rs`, `tests/conflict_scope.rs`, `tests/eval_suite.rs`, `tests/signed_approvals.rs`, `tests/upgrade.rs` and any other suite that `cargo test --workspace` shows terminating in a workspace with no head, only.
      - Check: `cargo test -p zbrain --test termination_lifecycle`.
      - stop_if: `apply` cannot reach the key store without a grant format change.
  - wave 3 (after T3):
    - T4 Make `reindex` and every read path check the set.
      - `reindex` verifies the set against the live head and rejects without rewriting canonical files.
      - An `approved` claim whose id is in the set is rejected in `reindex`, `trusted_claim_at`, `verify_historical_claim` and `trust.rs` closure.
      - `--as-of` reads the termination time from the set entry; with no entry it returns `gap`.
      - Phase 1 trusts the set without checking it against the head on reads. Combined attacks are closed in phase 2 (NG7).
      - Register `lifecycle/terminations.jsonl` as a trust input (manifest kind, `index_state.rs` validator arm, `is_trust_input_path`).
      - Tests: `f1_with_set_edit`, `f2_with_set_line_removed`, `f2_with_forged_index`, `reindex_*`, `read_*`, and `trust_input_*` for edit, create and delete.
      - Owner: engineer. Writes `index.rs`, `manifest.rs`, `index_state.rs`, `query.rs`, `trust.rs`, `mcp/gateway.rs` and `tests/termination_head.rs` only.
      - Check: `cargo test -p zbrain --test termination_head`.
      - stop_if: an existing test in `asof_verification`, `conflict_scope` or `slim_graph` breaks.
  - phase check: `cargo test --workspace`
- phase_slug: `trust-input`
  status: done
  - goal: R4 (live head on every read path), R6 (rotation) | depends_on: revoke-tracer
  - surfaces: `index_state.rs` (schema 6), `index.rs` (store the head counter and digest), `query.rs`, `trust.rs`, `view.rs`, `mcp/gateway.rs`, `cli.rs` (`doctor`, `key init --recover`), `signing.rs` | avoided: the upgrade ceremony, docs
  - escalate_when: the viewer or MCP cannot reach `key_dir` without new config, or bench p95 rises above 2s.
  - wave 1:
    - T5 Check the live head on `ask`, `--as-of`, `status`, the viewer and MCP `memory_ask`, including each `--include` workspace against its own head.
      - Each of these fails closed: a set digest that differs from the head, a missing head when a set exists, a bad signature, or a key that `key_allows_at(signed_at)` refuses.
      - The head counter stored in the index only detects a stale index; it is not the protection.
      - `doctor` names each case and exits `2`.
      - `key init --recover` verifies each old head (with the retired key) and its set digest before it re-signs (test `rotate_verifies_before_resign`). A head signed by a revoked key fails closed (NG8).
      - Combined-attack tests: `head_live_f2_set_and_index` (claim + set + index edited) and `head_live_f1_entry_and_index`, plus `head_live_symlinked_home`.
      - `doctor` prints a `claim revoke` command for each approved claim already in the set.
      - Owner: engineer. Writes `index_state.rs`, `index.rs`, `query.rs`, `trust.rs`, `view.rs`, `mcp/gateway.rs`, `cli.rs`, `signing.rs`, `termination.rs`, and `head_live_*` in `tests/termination_head.rs` plus `rotate_*` in `tests/termination_lifecycle.rs` only.
      - Check: `cargo test -p zbrain --test termination_head -- head_live_ && cargo test -p zbrain --test termination_lifecycle -- rotate_`.
      - stop_if: re-signing during recover needs to read a key other than the retired and new ones.
  - phase check: `cargo test --workspace`
- phase_slug: `seed`
  status: done
  - goal: R5 | depends_on: trust-input
  - surfaces: the upgrade and `key init` flows in `lifecycle.rs`/`cli.rs`/`signing.rs`, `termination.rs` `seed_head`, the doctor finding, `tests/termination_head.rs` `seed_*` and `tests/upgrade.rs` | avoided: the approval signing domain
  - escalate_when: seeding would need to re-sign a legacy terminated row (NG3), or the TTY ceremony cannot be driven in tests the way `approve_ceremony.rs` does.
  - wave 1:
    - T6 Seed through `zbrain upgrade [--workspace]` and `key init`.
      - List every terminated claim, plus every approved claim listed in the `supersedes` of a signed, approved successor.
      - Clamp any `at` later than the seed time to the seed time. For claims taken from `supersedes`, use the successor's signed `verified.at`.
      - A TTY confirm shows the last 16 hex of the set digest, then the set is written and the first head is signed.
      - A workspace whose head already verifies is skipped (`second_upgrade_run_is_a_no_op` stays green); re-seeding over a head that does not verify is refused.
      - `doctor` names any workspace that is not seeded yet.
      - Tests: `seed_basic`, `seed_clamps_future_at`, `seed_includes_signed_supersedes`, `seed_refuses_reseed_on_mismatch`, `seed_skips_verified_head`.
      - Owner: engineer. Writes `lifecycle.rs`, `cli.rs`, `signing.rs`, `termination.rs`, `tests/termination_head.rs` `seed_*`, `tests/upgrade.rs`, and the `key init` TTY drivers in `tests/signed_approvals.rs` and `tests/embed_readiness.rs` only.
      - Check: `cargo test -p zbrain --test termination_head -- seed_ && cargo test -p zbrain --test upgrade`.
      - stop_if: `upgrade` ordering conflicts with the v1→v2 resign batch.
  - phase check: `cargo test --workspace`
- phase_slug: `docs-gate`
  status: done
  - goal: R7, R8 | depends_on: seed
  - surfaces: `docs/adr/0002-signed-approvals.md`, `AGENTS.md`, `trusted-memory-spec.md`, `CHANGELOG.md`, `docs/cli-contract.md`, and `scripts/smoke.sh` only if smoke needs to revoke | avoided: production code
  - escalate_when: the docs and `--help` disagree, or the full gate fails outside the new suites.
  - wave 1:
    - T7 Write the docs: the ADR 0002 amendment (set, head, intent, seed, rotation, NG1–NG8 as accepted limits), the AGENTS.md gotcha line, the spec lifecycle section, and the CHANGELOG entry under Unreleased that flags the breaking revoke change (worker, writes the doc files above only). Check: `for f in docs/adr/0002-signed-approvals.md AGENTS.md trusted-memory-spec.md CHANGELOG.md; do rg -q 'termination head' $f || exit 1; done`. stop_if: a doc claims a behavior the code lacks.
  - wave 2 (after T7):
    - T8 Run the full gate and the bench, then record the results in `## Validation` (engineer, writes `## Validation` in this plan and `docs/proofs/rust-bench-100k.json` only). Check: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check && make smoke && make bench && git diff --check`. stop_if: bench p95 is above 2s.
  - phase check: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check && make smoke && git diff --check`

## Log
- 2026-12-06T05:01:01Z — revoke-tracer — start — wave 1 (T1 repro tests, T2 termination.rs) on sub-agents in worktrees; base 482f455
- 2026-12-06T05:01:43Z — revoke-tracer — decision — baseline: 482f455 cargo test --workspace rc=0 (all suites ok, lib 440 passed)

- 2026-12-06T05:14:21Z — revoke-tracer/T1 — done — check: per-test --exact loop; all 5 (f1_revoke_future_at, f1_supersede_future_at, f1_mcp_as_of, f2_revoke_resurrect, f2_supersede_resurrect) fail at the SECURITY assert (status ready, rebuild clean). Surfaces: crates/zbrain/tests/termination_head.rs. Worker: engineer/opus, branch worktree-agent-aedbbe9a0b10eee42 @ f2741ae. Tested source: c8fcace + staged diff sha256:39c07b45aff7. These are the red tests themselves. stop_if: not matched.
- 2026-12-06T05:14:21Z — revoke-tracer/T2 — done — check: `cargo test -p zbrain --lib termination` 17 passed; `--lib` 457 passed; clippy and fmt clean. Surfaces: termination.rs (new), lib.rs, signing.rs (6 fns raised to pub(crate)). Worker: engineer/opus, branch worktree-agent-ad6c59c87fe4c74c8 @ 5980999. Tested source: c8fcace + staged diff sha256:39c07b45aff7. Red-first: unit tests written with the module. stop_if: not matched (KeyStore API unchanged).
- 2026-12-06T05:14:21Z — revoke-tracer/T2 — decision — accepted DESIGN deviation: an intent left behind after the head write (set already equal to the signed head) is discarded rather than failing closed, as R6 requires. Test: termination_intent_after_head_write_is_discarded.
- 2026-12-06T05:14:21Z — revoke-tracer/T2 — decision — open for T3: a torn trailing set line (crash mid-append) makes resolve_intent error and needs manual repair. T3 should truncate a trailing partial line that is a byte prefix of the intended line. Also remove the module's cfg_attr(dead_code) allow once T3 wires it in.
- 2026-12-06T05:14:21Z — revoke-tracer — decision — wave-1 session digest signal "repeat tool=Poll count=5" was the lead waiting on background workers, not a loop. skip: scout supervisor run.
- 2026-12-06T05:34:43Z — revoke-tracer/T3 — done — check: `cargo test -p zbrain --test termination_lifecycle` 16 passed; `cargo test --workspace` all suites ok except exactly the 5 termination_head repros (still red at the SECURITY assert, read side is T4); lib 457; clippy, fmt and diff --check clean; make smoke OK (worker). Surfaces: lifecycle.rs, approval.rs, cli.rs, workspace.rs, termination.rs, tests/termination_lifecycle.rs (new), fixture setup in asof_verification/conflict_scope/eval_suite/signed_approvals/upgrade (key init first; no assertion weakened). Worker: engineer/opus in the main checkout, commits 1eac964 and 3083bd6. Lead re-ran the tests at 3083bd6. Red-first: 15/16 failed before wiring. stop_if: not matched (grant format unchanged).
- 2026-12-06T05:34:43Z — revoke-tracer/T3 — decision — intent format extended (option A): `{ws}.pending` = sha256 hex + the full intended line. Resolve truncates a torn trailing line only when it is a strict prefix of that line and the bytes before it verify against the head. Location stays the key dir, as ní confirmed.
- 2026-12-06T05:34:43Z — revoke-tracer/T3 — decision — batch apply cannot terminate a claim (prepare_batch_challenge refuses non-empty superseded_ids), so the plan's "batch apply hook" premise is void. lifecycle_batch_apply_appends pins two things: a superseding batch item is refused, and batch apply resolves a pending intent.
- 2026-12-06T05:34:43Z — revoke-tracer/T3 — decision — after a crash re-run, the set entry keeps the first run's `at` and the canonical transition gets the re-run's. The signed set entry is authoritative for as-of (T4 reads `at` from the set). Accepted fail-closed side effects: MCP prepare of a supersede in an unseeded workspace still writes a challenge, and apply refuses with canonical unchanged; workspace create refuses when the key dir exists but cannot sign.
- 2026-12-06T05:34:43Z — revoke-tracer — start — wave 3 (T4 read paths + trust-input registration) on an engineer in the main checkout; base 3083bd6
- 2026-12-06T06:36:26Z — revoke-tracer/T4 — done — check: `cargo test -p zbrain --test termination_head` 16 passed (5 repros + 11 new). Red-first: 0/16 before the src change. Surfaces: index.rs, index_state.rs, manifest.rs (new kind "terminations"), query.rs, trust.rs, termination.rs (read helpers only), tests/termination_head.rs. Worker: engineer/opus t4-readpaths-2 in the main checkout, commit 25a06e2 (the first T4 agent died in a session restart after writing only tests; resumed from its diff). stop_if: not matched (asof_verification, conflict_scope, slim_graph unchanged and green). Read-path audit: user-facing approved reads go through trusted_query, scan_workspace_trusted or read_trusted, so gateway.rs needed no edit.
- 2026-12-06T06:36:26Z — revoke-tracer/T4 — decision — accepted deviations:
  1. The inherited forge test built the manifest with json! (sorted keys) and passed vacuously; it now uses manifest::TrustInput.
  2. match_temporal_claim still drops a terminal claim when the canonical `at` <= as_of before consulting the set. This only narrows trust, so a back-dated canonical `at` yields gap. Open for T5: make the set entry the only clock.
  3. TrustValidator::from_store reads the set without a head or manifest binding (status, viewer, MCP read_trusted). T5 adds the live-head check there.
  INDEX_SCHEMA_VERSION stays 5 until T5.
- 2026-12-06T06:36:26Z — revoke-tracer — done — phase check: `cargo test --workspace --no-fail-fast` at 25a06e2, all binaries ok (lib 460, termination_head 16, termination_lifecycle 16), no FAILED; clippy -D warnings, fmt --check and git diff --check clean (lead re-ran them); make smoke OK (worker). Next: independent verifier, then the gate.
- 2026-12-06T06:50:50Z — revoke-tracer — decision — independent verifier (opus, v-revoke-tracer) on c8fcace..25a06e2: REQUEST_CHANGES. Blocker:
  - The digest that revoke and supersede record is the file's unauthenticated verified.digest (lifecycle.rs:745/755, :208/251).
  - Attack: tamper the claim and recompute its digest, owner revokes, attacker restores the signed bytes. Probes gave ask ready and read_trusted approved.
  - Other findings: (2) on paths that skip the index, a restored claim plus an emptied set revives it (T5; NG7 reworded to cover it); nits: lifecycle dir fsync (4), set open without O_NOFOLLOW (5).
- 2026-12-06T06:50:50Z — revoke-tracer — decision — a set entry terminates its claim id at every digest; the stored digest becomes informational. Append dedupes by id; with more than one entry for an id, as-of uses the earliest at. Entry and head formats are unchanged. Plan text updated (R4, T3, T4, NG7). Rejected alternatives:
  - record the signature-verified digest: unsigned or tampered claims have none;
  - refuse revoke on a bad signature: AGENTS.md keeps unsigned approved claims revocable.
  Precondition handed to the fix as its stop_if: no legitimate flow trusts a terminated id again at another digest. That is the plan's escalate_when.
- 2026-12-06T06:50:50Z — revoke-tracer — start — fix wave (T4b: id-keyed termination + nits 4/5) on an engineer in the main checkout; base da76f1b
- 2026-12-06T07:04:43Z — revoke-tracer/T4b — done — check: `cargo test -p zbrain --test termination_head` rc=0, 20 passed; `--test termination_lifecycle` rc=0, 17 passed. Red-first: with the src at dd0f07f and the new tests, f2_tampered_then_revoked_restore, f2_tampered_then_superseded_restore, f2_tampered_restore_with_forged_index and read_asof_uses_earliest_entry failed at their trust asserts (rc=101), and lifecycle_duplicate_id_other_digest_is_noop failed with the set changed. Surfaces: termination.rs (lookup and dedupe by id, O_NOFOLLOW, dir fsync), query.rs, trust.rs, lifecycle.rs (doc comment only), tests. Worker: engineer/opus t4b-idkey, commits 95b824c and 5392571. stop_if: not matched. Id-reuse audit: ids are random (claims.rs:210), write_draft refuses to overwrite a non-draft, approve takes drafts only, migrate and resign keep the id and only touch approved claims, and seed has no caller yet.
- 2026-12-06T07:04:43Z — revoke-tracer/T4b — decision — accepted deviations: termination_round_trip no longer asserts digest narrowing; seed still dedupes by (id, digest), which is harmless because reads use the earliest entry per id. Open for later (existing behaviour, not this phase): an approved claim tampered without a recomputed digest cannot be revoked (verify_claim_digest at lifecycle.rs:208/745). It is untrusted while tampered, but the owner can revoke only after it is restored. Fold into T5 or T6 if cheap.
- 2026-12-06T07:04:43Z — revoke-tracer — done — phase check rerun at 5392571: `cargo test --workspace --no-fail-fast` rc=0 (21 result lines, 625 passed, 0 failed); clippy -D warnings, fmt --check and git diff --check rc=0 (lead). Next: a fresh independent verifier on c8fcace..5392571.
- 2026-12-06T07:19:35Z — revoke-tracer — decision — fresh independent verifier (opus, v2-revoke-tracer) on c8fcace..5392571: APPROVE_WITH_REQUESTS, no blocker.
  - Its own runs: termination_head rc=0 (20), termination_lifecycle rc=0 (17); workspace suites all ok.
  - The lib flaked once on signing::tests::revoked_key_rejects_every_claim_it_signed, a pre-existing test-helper bug (signing.rs:1104 writes key_id unquoted; blame f23f02c). It passed on rerun (461).
  - 11 probes held: tamper/restore, --include, closure, injected line, loose key, as-of boundaries, conflicts, crash re-run.
  - Requests, all nits routed to later phases:
    - N1 → T5: write_key_file and remove_intent do not fsync the head dir; fail closed, manual repair.
    - N2 → T5 doctor: a draft approved with an id already in the set is never trusted; doctor should name it.
    - N3 → T5/T7: reindex message between a crash and its re-run should hint to re-run the command.
    - N4 → T5: a forged index plus a restored conflict target drops the block (NG7 class).
    - N5 → T6: revoke help says "zbrain upgrade", but upgrade does not seed until T6; do not release before T6.
    - S1: fix the flaky key_id test helper separately.
- 2026-12-06T07:19:45Z — revoke-tracer — done — gate: `zhrn plan gate revoke-tracer --verdict APPROVE_WITH_REQUESTS --mode full --judge independent --judge-model claude-opus-5-5` rc=0; v: line recorded at 970fc46. Next: trust-input.
- 2026-12-06T14:56:36Z — trust-input — start — swarm partition of T5, owner-requested ("swarm làm luôn T5"); base 809dcff. T5a (engineer/opus, worktree): live head on read paths, schema 6, N3, N4 — writes index_state.rs, index.rs, query.rs, trust.rs, view.rs, mcp/gateway.rs and head_live_* in tests/termination_head.rs. T5b (engineer/opus, worktree): doctor cases, N2, key init --recover, N1 — writes cli.rs, signing.rs, termination.rs, and rotate_*/doctor_* in tests/termination_lifecycle.rs. No shared file; anything outside a set is held for the lead.
- 2026-12-06T16:07:49Z — trust-input/T5a — done — red-first: 8 head_live_* tests 0/8 at fee38c4; landed d9b8bb1, 3b9c424, a06f3d1 (live head on read paths, schema 6 termination_state, N3 hint, N4 approved-in-set error). Bench p95 1.10s (NoHead path only).
- 2026-12-06T16:07:49Z — trust-input/T5b — done — red-first: 0/10; landed df2eb89, 3cd9251 (doctor head cases + N2 revoke command, key init --recover, N1 dir fsync).
- 2026-12-06T16:07:49Z — trust-input — decision — key init --recover re-signs every verified head with the new key (counter and set_digest kept) and aborts with no file change on any failure; an unseeded workspace is a doctor finding (exit 2); doctor's revoke command carries --reason.
- 2026-12-06T16:07:49Z — trust-input — done — integration: one T5a×T5b interaction failed (doctor duplicated a pending-intent finding and said "zbrain reindex"); fixed in 36477f9 (IndexError::Termination, doctor folds it into head findings). Held fixture diff landed 519ae7e. Phase check: cargo test --workspace 645 passed 0 failed; clippy, fmt, diff-check rc 0; make smoke OK.
- 2026-12-07T12:08:10Z — trust-input — decision — verifier 2 (claude-opus-5-5, independent) on fee38c4..9f80cf4: REQUEST_CHANGES, no trust hole found; all in-scope combined attacks fail closed.
- 2026-12-07T12:08:10Z — trust-input — decision — correction to the 16:07:49Z decision entry: key init --recover leaves every file unchanged only for failures before the key commit. A re-sign failure after it leaves the new key committed and the head signed by the retired key; that head still verifies, and the next lifecycle command signs a new head with the new key (test recover_resign_failure_leaves_a_valid_head).
- 2026-12-07T12:08:10Z — trust-input — decision — the head and intent live in the key dir, outside the workspace, so the index records the head in termination_state instead of a manifest entry; tests trust_input_head_{edit,delete,create}_fails_closed and trust_input_intent_create_fails_closed cover the AGENTS.md trust-input rule for them.
- 2026-12-07T12:08:10Z — trust-input — done — fixes for verifier 2: doctor names a blocking head finding first (unseeded with no set keeps the old precedence); red-first 4/4 failing (3 doctor next_action, 1 recover message). cargo test --workspace 653 passed 0 failed; clippy, fmt, diff-check rc 0; make smoke OK.
- 2026-12-07T12:08:10Z — trust-input — decision — open, owner decision needed: a pending intent plus a lost key deadlocks. Recover refuses on the intent; deleting the .pending file is not enough when the crash came after the set line, because the set then mismatches the head and recover still refuses. Any escape hatch is a new trust policy. Open nits: read_trusted serves a non-approved claim without a head check; head/intent reads have no O_NOFOLLOW; an empty set without a head is labelled Unseeded (NG6).
- 2026-12-07T12:18:46Z — trust-input — decision — verifier 3 (claude-opus-5-5, independent) on 9f80cf4..c5a2cc2: REQUEST_CHANGES. S2 and Std1 fixed, predecessor S1 cases fixed, S3 log entry confirmed accurate; new regression: an unseeded workspace on a fresh index was told to reindex forever; an unusable key also looped. Note: 60b560f's subject overstates (only intent creation is tested; edit or delete of an intent does not weaken ask).
- 2026-12-07T12:18:46Z — trust-input — done — 99b0047: doctor separates a head finding from one that blocks reindex; an unusable key gets "fix the approval signing key finding, then zbrain reindex" with no duplicate; recover message names revoke or supersede. Red-first 3/3 on c5a2cc2's cli.rs. cargo test --workspace 655 passed 0 failed; clippy, fmt, diff-check rc 0; make smoke OK.
- 2026-12-07T12:28:49Z — trust-input — decision — verifier 4 (claude-opus-5-5, independent) on c5a2cc2..8151f35: APPROVE_WITH_REQUESTS; every probed head/key case picks a next_action that makes progress, recover message confirmed. Requests done in 3e47442 (pin missing-key and unseeded-stale-index next_action, comment). Routed: unseeded has no exit until T6 seeds (N5); one cause can still give a second "index is stale … reindex" finding beside the head finding (nit, open); losing the whole key dir with a non-empty set leaves "set without a head" with no recovery command (NG1/NG8, owner note).
- 2026-12-07T12:28:49Z — trust-input — done — phase check at 3e47442: cargo test --workspace passed=657 failed=0; clippy, fmt, diff-check rc 0; make smoke OK.
- 2026-12-07T12:29:04Z — trust-input — done — gate: `zhrn plan gate trust-input --verdict APPROVE_WITH_REQUESTS --mode full --judge independent --judge-model claude-opus-5-5 --plan termination-head` rc=0; v: line recorded at 62091b3. Next: seed.
- 2026-12-08T11:37:23Z — seed/T6 — start — implement directly (no engineer dispatch): termination::seed_state/seed_set, ClaimStore::seed_check/commit_seed, a shared seed ceremony in upgrade (after the v1→v2 resign) and key init (after the key commit, prompt opened before any write).
- 2026-12-08T11:37:23Z — seed/T6 — decision — the seed ceremony prompts even for an empty set: the Goal's second-round decision keeps empty-head writes to `workspace create`, and a pre-seed F2 restore makes the set look empty, so the owner must see the count. Seed collection refuses when the claim scan has invalid files (a hidden terminated claim would drop out), and keeps one entry per id with the earliest at.
- 2026-12-08T11:45:50Z — seed/T6 — done — seed lands: upgrade and key init seed every unseeded workspace head through a TTY confirm of the set digest suffix; a verified head is skipped, a head that does not verify is refused, a wrong suffix writes nothing. termination_head seed_* 9/9 (basic, clamps future at, includes signed supersedes, ignores supersedes of an unsigned successor, refuses reseed on mismatch, skips verified head, wrong suffix writes nothing and reruns, refuses an invalid claim file, unlocks revoke and clears doctor); upgrade 10/10; signed_approvals 21/21. Phase check: cargo test --workspace 21 suites ok 0 failed; clippy -D warnings, fmt, diff-check rc 0; make smoke OK. N5 closes: the revoke help that points at `zbrain upgrade` is now true.
- 2026-12-08T12:12:04Z — seed/T6 — decision — verifier 5 (claude-opus-5-5, independent) on 54679d6..8cc4a1b: APPROVE_WITH_REQUESTS, 668 passed 0 failed. Important: (1) a superseded predecessor hidden (draft or deleted) at seed time drops out of the set and is served once restored; (2) a superseded claim's forged future transition at is clamped to seed time instead of bounded by the signed successor's verified.at, so --as-of between them serves it; (3) the ceremony prints writer-controlled `by`/`title` raw, so control characters can draw or erase reviewed lines (batch title predates T6). Nits routed to open items: set without a head is overwritten silently (NG1), RFC3339 error names no file, doctor's unseeded finding does not hint `zbrain upgrade`, key init now needs a TTY when a workspace exists (T7 docs), AlreadySeeded race reports plan counts, commit_seed's digest recheck is a tautology. Decision: a signed successor naming a missing or non-terminal (draft) predecessor refuses the seed — refusing can be relaxed later, a seeded omission cannot be re-seeded; no CLI path lets a signed successor name a draft (lifecycle.rs supersede requires approved). Not in T6: the reindex invariant "an approved claim named in a signed successor's supersedes must be in the set" (closes the hidden-successor variant) — owner call, residual risk goes to T7 docs.
- 2026-12-08T12:12:04Z — seed/T6 — done — fix for verifier 5: the successor walk looks up every scanned claim, adds approved/superseded/revoked predecessors at the successor's verified.at (earliest at wins over a clamped forged one) and refuses a missing or draft predecessor; ceremonies escape control characters in every shown field (seed lines and the key-init/upgrade batch); a clamped entry shows "(clamped from <forged>)". Red-first 5/5 on 8cc4a1b (seed_refuses_a_superseded_predecessor_hidden_as_draft, seed_refuses_a_missing_superseded_predecessor, seed_bounds_a_superseded_at_by_the_successor, seed_ceremony_escapes_control_characters, seed_ceremony_labels_a_clamped_at), seed_* 14/14. Phase check: cargo test --workspace passed=673 failed=0 (21 suites); clippy -D warnings, fmt, diff-check rc 0; make smoke OK.
- 2026-12-08T12:23:34Z — seed/T6 — decision — verifier 6 (claude-opus-5-5, independent) on 8cc4a1b..42a3a6f: REQUEST_CHANGES, 673 passed 0 failed. Findings (1)/(2) closed only at depth one: in a chain A -> B -> C the walk skipped B's supersedes because B is superseded, so A hidden (resurrected, draft, deleted) or with a forged future at still escapes. Finding (3) closed for Cc only; bidi/format characters and a literal backslash still pass (nit). The refusal on a legitimately deleted predecessor locks lifecycle with no exit besides history (decision stands; T7 documents it). Decision: a terminated successor counts when it verifies as it stood when approved (terminal transition binds verified_digest, approved-view digest and owner signature verify — the same check ask --as-of uses), so its supersedes is signed content.
- 2026-12-08T12:23:34Z — seed/T6 — done — fix for verifier 6: signed_when_approved lets every signed successor, terminated or not, name its predecessors; shown() also escapes bidi, zero-width, line/paragraph separators and backslash. Red-first 4/4 (seed_follows_a_supersede_chain_past_a_resurrected_head, seed_refuses_a_chain_predecessor_hidden_as_draft, seed_bounds_a_chain_predecessor_at_by_its_signed_successor, widened seed_ceremony_escapes_control_characters) plus guard seed_ignores_supersedes_of_a_tampered_terminated_successor; seed_* 18/18. Phase check: cargo test --workspace passed=677 failed=0 (21 suites); clippy -D warnings, fmt, diff-check rc 0; make smoke OK.
- 2026-12-08T12:35:17Z — seed/T6 — decision — verifier 7 (claude-opus-5-5, independent) on 42a3a6f..1cfcb5c: APPROVE_WITH_REQUESTS, 677 passed 0 failed; chain variants closed (depth 4, multi-id successor, revoked successor, forged at bounded). Important residual, wider than the logged one: a writer without the key who resurrects A and alters a superseded middle link B makes the seed drop A with no finding anywhere (reindex clean, doctor healthy, ask serves A). Requests: (a) owner decides the residual — the floor case (strip B's signature, drop A from B.supersedes, recompute B's digest) looks exactly like a legacy unsigned row, so no seed-time check closes it; (b) refuse when a successor carries a signature that no longer verifies. Nits: whitespace runs in by/title can wrap a fake ceremony line; more invisible ranges; stale seed_entries doc comment. Low, pre-existing: a forged revoke on an innocent approved claim enters the seed via its own status (fails closed, listed in the ceremony).
- 2026-12-08T12:35:17Z — seed/T6 — done — requests (b) and nits: a successor with supersedes whose signature block verifies neither as approved (v2) nor as v1 refuses the seed; shown() escapes `"`, U+206A–206F, tag characters and Hangul fillers and collapses whitespace runs; ceremonies quote by/title; seed_entries doc updated. Red-first 3/3 (seed_refuses_a_successor_whose_signature_no_longer_verifies and seed_refuses_a_tampered_signed_chain_link replace the two skip guards, seed_ceremony_collapses_whitespace_in_free_text); seed_* 19/19. Phase check: cargo test --workspace passed=678 failed=0 (21 suites); clippy -D warnings, fmt, diff-check rc 0; make smoke OK. Open for the owner before the gate: request (a).
- 2026-12-08T12:36:09Z — seed/T6 — decision — owner (AskUserQuestion): (1) the strip-signature chain residual is accepted and documented in T7 — the seed trusts what is on disk when it runs; the owner seeds from a clean checkout checked against git and reviews the listed entries; (2) the pending-intent plus lost-key deadlock goes to the backlog as a follow-up outside this plan: an owner-signed termination reset command; T7 documents restoring the key from backup meanwhile.
- 2026-12-08T12:36:15Z — seed — done — gate: `zhrn plan gate seed --verdict APPROVE_WITH_REQUESTS --mode full --judge independent --judge-model claude-opus-5-5 --plan termination-head` rc=0 at 994cf43 (verifier 7's requests: (b) done in 994cf43, (a) decided by the owner). Next: docs-gate.
- 2026-12-08T13:41:50Z — docs-gate — start — swarm wave 1: one T7 owner (engineer/opus) for every doc file plus the help strings, branched from e5525e6; T8 (gate + bench) runs in the main thread on the integrated tree, and the main thread alone writes this plan. rc=101 on the frontmatter base line is the base check at 1847fee (red-first F1/F2 repros fail on master), not a fault.
- 2026-12-08T13:41:50Z — docs-gate — decision — owner: `upgrade --help` and `key init --help` omit the termination-head seed (and `--recover` omits re-signing heads), which trips escalate_when; the help-string fix joins T7, so T7 writes `crates/zbrain/src/cli.rs` help text (and help tests) as well as the docs.
- 2026-12-08T14:38:25Z — docs-gate/T7 — done — engineer/opus, branch t7-docs 4ff3dec + 7d0a795, fast-forwarded. Wrote the ADR 0002 amendment (2026-12-08), AGENTS.md gotcha + NG3 rewording, spec §5, CHANGELOG Unreleased (seed step, index schema 6, BREAKING revoke/key init TTY), and the upgrade/key init help strings with test `upgrade_and_key_init_help_name_the_termination_head_seed`. Aggregate: all 41 test names the docs cite exist; R7 rg check rc=0. Left out of scope: `docs/proofs/surface.txt` holds the old upgrade help; `signing.rs:393` still says "rotation is a separate ceremony"; `docs/cli-contract.md` unchanged (prompts stay on stderr). 451f411 points the ADR at the completed plan path.
- 2026-12-08T14:38:25Z — docs-gate/T8 — done — full gate green; bench p95 1.677s on rerun (see Validation). stop_if matched on run 1 (3.445s under host load); owner chose the rerun.
- 2026-12-08T14:52:17Z — docs-gate — done — verifier 9 (verifier/opus, independent) at 62e86b8: APPROVE_WITH_REQUESTS. S1 unseeded `--as-of` answers gap for every terminated claim (docs said legacy reads), S2 CHANGELOG BREAKING missed scripted `upgrade` needing a TTY until seeded, S3 ADR link to completed/ resolves on close, S4 dirty-marker citation; nits N1 stale help snapshot, N3 doctor_names_ covers 6 of 8 findings, N4 key init stops at the first failed seed, N5 approve help, N6 run upgrade before key init. Fixed in b052aa7 (docs, help strings, `docs/proofs/surface.txt`). Not fixed, open: N2 `signing.rs:393` error text still says "rotation is a separate ceremony"; no tests for the KeyRefused/Invalid doctor findings; bench p95 1.53× the 0.6.0 proof under uncontrolled load. Phase check at b052aa7: fmt, `cargo test --workspace` (679 passed / 0 failed), clippy `-D warnings`, `make smoke`, `git diff --check` all rc=0; R7 rg rc=0.

## Validation
- 2026-12-08T14:38:25Z — docs-gate/T8 at 7d0a795 (+ 451f411, ADR link only), main thread:
  - `cargo test --workspace` rc=0, 679 passed / 0 failed
  - `cargo clippy --workspace --all-targets -- -D warnings` rc=0; `cargo fmt --all -- --check` rc=0; `make smoke` rc=0 ("smoke: OK"); `git diff --check` rc=0
  - `make bench` run 1 rc=2: p95 3.445s (stop_if matched) under host load average 67–107 from other processes (headless chromium, node); owner chose a rerun when idle
  - `make bench` run 2 rc=0: corpus 100000, p50 1.554s, p95 1.677s, p99 1.685s, 40 samples (load 18 at start, 57 at end); proof in `docs/proofs/rust-bench-100k.json`. Under target, but p95 is 1.53× the committed 0.6.0 proof (1.098s); host load was not controlled, so whether the live-head check adds query cost is unmeasured (open item)
  - R7 check: `for f in docs/adr/0002-signed-approvals.md AGENTS.md trusted-memory-spec.md CHANGELOG.md; do rg -q 'termination head' $f || exit 1; done` rc=0

## Current State and Next Action
- active_phase: none (all four phases gated)
- lifecycle_status: complete
- blockers: none
- open_items: follow-ups outside this plan: owner-signed termination reset for the pending-intent plus lost-key deadlock (documented: restore the key from backup); `signing.rs:393` rotation error text; doctor tests for the KeyRefused and Invalid findings; bench p95 re-measure on an idle host (1.53× the 0.6.0 proof under load); seed nits (silent replace of a headless set, RFC3339 error without a file, doctor unseeded finding without an `upgrade` hint, AlreadySeeded race reporting plan counts, tautological digest recheck in `commit_seed`); trust-input nits (read_trusted asymmetry, no O_NOFOLLOW on head/intent reads, empty set labelled Unseeded, a second stale-index finding beside a head finding); the S1 flaky test helper; the unrevocable tamper-without-recompute claim (see Log)
- exact_next_action: none in this plan; follow-ups: owner-signed termination reset (pending intent + lost key), signing.rs:393 rotation text, doctor tests for KeyRefused/Invalid, bench re-measure on an idle host, the seed and trust-input nits in open_items; master lacks this branch, so merge/release is the owner's call
