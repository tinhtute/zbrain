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
- approach: not-planned

## Log

## Validation

## Current State and Next Action
- active_phase: none
- lifecycle_status: planned
- blockers: none
- open_items: termination set location (workspace-relative and manifest-covered, or a home-level file) and the head file format are decided in to-plan
- exact_next_action: to-plan
