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
---
---
status: active
lane: high-risk
---
# Signed termination head for revoke and supersede

## Goal
- outcome: a writer who can edit files inside `ZBRAIN_HOME` but cannot use the owner key can no longer bring a revoked or superseded claim back into trusted results. That covers both moving a terminal transition's `at` into the future (F1) and deleting the terminal transition while setting `status: approved` (F2). Every revoke and supersede appends to a per-workspace termination set and advances an owner-signed head that lives in the key dir.
- success_signal: the F1 and F2 repro tests fail on `master` (the terminated claim is served as `ready`) and pass after the change (`gap` or `blocked`, or `reindex` rejects). `cargo test --workspace`, clippy `-D warnings`, `cargo fmt --check` and `make smoke` are green.
- actors: the owner, who runs `claim revoke`/`supersede`, `upgrade` and `key init`; agents that read through `ask`/MCP `memory_ask` (with and without `as_of`); and anyone with T2 write access to `ZBRAIN_HOME` (the threat).
- authority:
  - `docs/adr/0002-signed-approvals.md` Decision 3 makes revoke/supersede signing a follow-up.
  - Owner decisions on 2026-12-06:
    - the signed head lives outside `ZBRAIN_HOME` (B');
    - revoke requires the owner key;
    - rows that are already terminated are seeded through a TTY ceremony.
  - Architect report, 2026-12-06:
    - F1 is at `query.rs:1347-1360` and `291-296`, and MCP `as_of` at `mcp/gateway.rs:268`;
    - F2: nothing rejects an approved claim that is listed as terminated;
    - the manifest covers only workspace-relative paths (`index.rs:1410-1427`, `manifest.rs:12-15`).
  - The AGENTS.md trust-input rule.
- requirements:
  - R1: `ask --as-of` at the current time (and MCP `memory_ask` `as_of`) does not return a revoked claim as `ready` after its revoke `at` has been edited into the future. | acceptance: `cargo test -p zbrain --test termination_head f1_` | source: architect F1, owner decision B'
  - R2: a claim whose terminal transition was deleted and whose `status` was reset to `approved` makes `reindex` reject it, or makes `ask` fail closed. Before this change that claim is accepted. | acceptance: `cargo test -p zbrain --test termination_head f2_` | source: architect F2
  - R3: `claim revoke`, `claim supersede` and lifecycle `apply` each append `(workspace, id, digest, kind, at)` to the termination set, then advance a head signed by the owner key (counter + set digest). If the key is missing or loose, the command fails closed and leaves every file unchanged. | acceptance: `cargo test -p zbrain --test termination_head lifecycle_` | source: owner decision "revoke requires the key"
  - R4: `reindex`, `ask`, `--as-of`, `status`, the viewer and MCP check the live head against the set. Each of these makes the read fail closed: a set digest mismatch, a missing head once the workspace is seeded, or an edit, creation or deletion of the set file. `doctor` names the cause. | acceptance: `cargo test -p zbrain --test termination_head head_` | source: AGENTS.md trust-input rule, architect (live check at query time)
  - R5: `zbrain upgrade` seeds every claim that is already terminated into the set and signs the first head in a TTY ceremony (TOFU on the current state). Before seeding, `doctor` names a workspace that has terminated claims but no head. | acceptance: `cargo test -p zbrain --test termination_head seed_` | source: owner decision "seed via ceremony"
  - R6: an ADR 0002 amendment (or a new ADR), AGENTS.md, `trusted-memory-spec.md` and CHANGELOG describe the head, the revoke key requirement and the seed step. | acceptance: `rg -n 'termination head' docs/adr AGENTS.md trusted-memory-spec.md CHANGELOG.md` | source: ADR 0002 Decision 3
  - R7: the full gate passes. | acceptance: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check && make smoke` | source: `.monows/PROJECT.md`
- non-goals:
  - NG1: protecting against rollback of the key dir itself. The key dir is the trust root.
  - NG2: F3. A forged revoke that suppresses a claim is equivalent to deleting its file and stays accepted.
  - NG3: making legacy terminated rows answer under `--as-of`. They gap because they have no *approval* signature; seeding blocks resurrection but does not re-sign them.
  - NG4: syncing the head across several devices or key dirs.
  - NG5: signing the transition body (A/C/D designs). B' was chosen instead.

## Phases and Verification
- approach: add a new module `crates/zbrain/src/termination.rs` that owns two files.
  - **Set:** an append-only termination set per workspace at `{workspace}/lifecycle/terminations.jsonl` (`0600`). Each line is one entry: `{workspace, id, digest, kind, at, by}`.
  - **Head:** a constant-size head at `{key_dir}/heads/{workspace}.yaml` (`0600`, dir `0700`). It holds `{schema: zbrain.termination-head/v1, workspace, counter, set_digest, key_id, sig}`, signed with the owner key under the domain `zbrain.termination/v1`.
  - **Reindex:** rejects any `approved` claim whose `(id, digest)` is in the set (closes F2).
  - **`--as-of`:** takes the termination time from the set entry, not from the transition in the claim file, and rejects a claim whose transition disagrees with its entry (closes F1).
  - **Rejected alternative: signing the transition body itself (A/C/D).** It changes the claim digest and the OKF format. It also does not block F2, because deleting a signed transition leaves nothing to verify.
- risks:
  - **Crash between the set write and the head write leaves them out of sync.** The set entry is written and fsynced first, then the head. A mismatch fails closed, and `doctor` names it. Recovery is `zbrain upgrade`, which re-runs the seed ceremony and TOFU-signs the current set.
  - **`claim revoke` now needs the key, which breaks existing users.** The error names `zbrain key init`, and the CHANGELOG flags the behavior change.
  - **An unseeded workspace still allows F2 (TOFU gap).** `claim approve`/`revoke`/`supersede` create an empty head when the workspace has no terminated claims. When terminated claims exist and there is no head, they refuse and point to `zbrain upgrade`.
  - **The index schema changes.** `INDEX_SCHEMA_VERSION` goes from 5 to 6, storing the head counter and set digest. An old index fails closed and needs `reindex`.
  - **Stop condition:** if the live head check pushes bench p95 past 2s, stop and ask the owner.
- seams:
  - Existing CLI: `claim revoke`, `claim supersede`, `reindex`, `ask --as-of`, `status`, `doctor`, `upgrade`.
  - MCP: `memory_ask` (`as_of`) and `claim_lifecycle apply`.
  - The `Lifecycle` API in `lifecycle.rs` and `KeyStore` in `signing.rs`.
  - New seam: the `termination.rs` API (`append_termination`, `verify_head`, `seed_head`) and the two file formats above.
- phase_slug: `revoke-tracer`
  status: planned
  - goal: R1, R2, R3 | depends_on: none
  - surfaces: `termination.rs` (new), `signing.rs`, `lifecycle.rs`, `cli.rs` (revoke opens the key), `index.rs` (reject terminated digests), `query.rs` (as-of uses the set), `tests/termination_head.rs` (new) | avoided: `view.rs`, `mcp/`, `upgrade`, docs
  - escalate_when: rejecting by `(id, digest)` would also reject a legitimate claim, such as a re-approval that produces the same digest, or F1 cannot be closed without changing the OKF claim format.
  - wave 1:
    - T1 Write the F1 and F2 repro tests that use the existing CLI (engineer, writes `crates/zbrain/tests/termination_head.rs` only). Output: the `f1_` and `f2_` tests compile and FAIL on the current code, and the red output is recorded in `## Log`. Check: `cargo test -p zbrain --test termination_head` exits non-zero on the f1_/f2_ asserts. stop_if: either repro passes on master.
    - T2 Write the `termination.rs` set and head: format, append, digest, Ed25519 sign/verify, and placement and mode checks under `key_dir` (engineer, writes `crates/zbrain/src/termination.rs`, `lib.rs` and `signing.rs` only). Output: unit tests cover the round trip, a tampered set, a tampered head, a wrong key, and loose modes. Check: `cargo test -p zbrain --lib termination`. stop_if: `KeyStore` needs a public API change beyond one accessor.
  - wave 2 (after T2):
    - T3 Make `claim revoke`, `claim supersede` and lifecycle `apply` require the key, append to the set, then advance the head. A missing or loose key fails closed with no file change. Create an empty head when the workspace has none and has no terminated claims (engineer, writes `lifecycle.rs`, `transition.rs`, `cli.rs` and `tests/termination_head.rs` `lifecycle_*` only). Check: `cargo test -p zbrain --test termination_head lifecycle_`. stop_if: `apply` cannot reach the key store without a grant format change.
    - T4 Make `reindex` reject an approved claim whose `(id, digest)` is in the set. Make `--as-of` read the termination time from the set entry and reject a mismatched transition (engineer, writes `index.rs` and `query.rs` only). Check: `cargo test -p zbrain --test termination_head f1_ f2_`. stop_if: an existing test in `asof_verification` or `conflict_scope` breaks.
  - phase check: `cargo test -p zbrain --test termination_head && cargo test -p zbrain --lib termination && cargo test -p zbrain --test asof_verification --test signed_approvals --test upgrade`
- phase_slug: `trust-input`
  status: planned
  - goal: R4 | depends_on: revoke-tracer
  - surfaces: `manifest.rs` (new kind), `index_state.rs` (validator arm, schema 6, store the head counter and digest), `index.rs` `is_trust_input_path`, `query.rs`/`trust.rs` (live head check on ask and status), `view.rs`, `mcp/gateway.rs`, `cli.rs` doctor | avoided: `upgrade`, docs
  - escalate_when: the live head check needs network or a home-level file that the manifest cannot cover, or bench p95 rises above 2s.
  - wave 1:
    - T5 Register `lifecycle/terminations.jsonl` as a trust input: add the manifest kind, the validator arm and the `is_trust_input_path` arm. Each edit, creation or deletion of the set must make `ask` fail closed, following the `tests/slim_graph.rs` pattern (engineer, writes `manifest.rs`, `index_state.rs`, `index.rs` and `tests/termination_head.rs` `head_trust_input_*` only). Check: `cargo test -p zbrain --test termination_head head_trust_input_`. stop_if: the manifest walker skips the `lifecycle/` dir by design.
  - wave 2 (after T5):
    - T6 Check the live head on `ask`, `--as-of`, `status`, the viewer and MCP `memory_ask`. Each of these fails closed: a set digest that differs from the head, a missing head when a set exists, a head counter that differs from the one stored in the index, or a bad signature. `doctor` names each case and exits `2` (engineer, writes `query.rs`, `trust.rs`, `view.rs`, `mcp/gateway.rs`, `cli.rs` and `tests/termination_head.rs` `head_live_*` only). Check: `cargo test -p zbrain --test termination_head head_live_ && cargo test -p zbrain --test trust_surfaces --test mcp_stale_and_legacy`. stop_if: the viewer or MCP cannot reach `key_dir` without new config.
  - phase check: `cargo test -p zbrain --test termination_head head_ && cargo test -p zbrain --test slim_graph --test trust_surfaces --test mcp_stale_and_legacy`
- phase_slug: `seed`
  status: planned
  - goal: R5 | depends_on: trust-input
  - surfaces: the upgrade flow in `lifecycle.rs`/`cli.rs`, `termination.rs` `seed_head`, the doctor finding, `tests/termination_head.rs` `seed_*` and `tests/upgrade.rs` | avoided: the approval signing domain and the `key init` ceremony
  - escalate_when: seeding would need to re-sign a legacy terminated row, which NG3 rules out, or the TTY ceremony cannot be driven in tests the way `approve_ceremony.rs` does.
  - wave 1:
    - T7 `zbrain upgrade [--workspace]` lists every terminated claim, then runs a TTY confirm that shows the last 16 hex of the set digest, writes the set and signs the first head. A re-run with an existing head re-seeds only after confirmation. `doctor` names any workspace that has terminated claims but no head. Approve, revoke and supersede refuse in that workspace (engineer, writes `lifecycle.rs`, `cli.rs`, `termination.rs`, `tests/termination_head.rs` `seed_*` and `tests/upgrade.rs` only). Check: `cargo test -p zbrain --test termination_head seed_ && cargo test -p zbrain --test upgrade`. stop_if: `upgrade` ordering conflicts with the v1→v2 resign batch.
  - phase check: `cargo test -p zbrain --test termination_head seed_ && cargo test -p zbrain --test upgrade --test approve_ceremony`
- phase_slug: `docs-gate`
  status: planned
  - goal: R6, R7 | depends_on: seed
  - surfaces: `docs/adr/0002-signed-approvals.md` (amendment closing Decision 3), `AGENTS.md` (runtime gotchas), `trusted-memory-spec.md`, `CHANGELOG.md`, `docs/cli-contract.md`, `scripts/smoke.sh` (only if smoke needs to revoke) | avoided: production code
  - escalate_when: the docs and `--help` disagree on the revoke key requirement, or the full gate fails outside `termination_head`.
  - wave 1:
    - T8 Write the docs: the ADR 0002 amendment (head, revoke key, seed, NG1–NG5 as accepted limits), the AGENTS.md gotcha line, the spec lifecycle section, and the CHANGELOG entry under Unreleased that flags the breaking revoke change (worker, writes the doc files listed above only). Check: `rg -n 'termination head' docs/adr AGENTS.md trusted-memory-spec.md CHANGELOG.md`. stop_if: a doc claims a behavior the code lacks.
  - wave 2 (after T8):
    - T9 Run the full gate and bench, then record the results in `## Validation` (engineer, writes `.monows/plans/active/termination-head.md` `## Validation` and `docs/proofs/rust-bench-100k.json` only). Check: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check && make smoke && git diff --check`. stop_if: bench p95 is above 2s.
  - phase check: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check && make smoke && git diff --check`

## Log

## Validation

## Current State and Next Action
- active_phase: none
- lifecycle_status: planned
- blockers: none
- open_items: none
- exact_next_action: work full phase revoke-tracer
