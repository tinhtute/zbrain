---
zhrn-plan: 1
lane: high-risk
base: 23b8014c7f51ae3842e597eb07d8180e1edf7397 rc=1
phase: wave1-foundation
phase: wave2-proposals
after: wave2-proposals wave1-foundation
phase: wave3-discovery
after: wave3-discovery wave2-proposals
phase: wave4-mcp
after: wave4-mcp wave3-discovery
phase: wave5-apply
after: wave5-apply wave4-mcp
phase: wave6-index
after: wave6-index wave5-apply
phase: wave7-acceptance
after: wave7-acceptance wave6-index
p: wave1-foundation 1 output,integration	test -f crates/zbrain/tests/ontology_cli.rs && cargo test -p zbrain --test ontology_cli
p: wave2-proposals 1 output,integration	test -f crates/zbrain/tests/ontology_proposals.rs && cargo test -p zbrain --test ontology_proposals
p: wave3-discovery 1 output,integration	test -f crates/zbrain/tests/ontology_discovery.rs && cargo test -p zbrain --test ontology_discovery
p: wave4-mcp 1 output,integration	test -f crates/zbrain/tests/ontology_mcp.rs && cargo test -p zbrain --test ontology_mcp
p: wave5-apply 1 output,integration	test -f crates/zbrain/tests/ontology_apply.rs && cargo test -p zbrain --test ontology_apply
p: wave6-index 1 output,integration	test -f crates/zbrain/tests/ontology_index_recovery.rs && cargo test -p zbrain --test ontology_index_recovery
p: wave7-acceptance 1 output,integration	test -f crates/zbrain/tests/ontology_acceptance.rs && cargo test -p zbrain --test ontology_acceptance
v: wave1-foundation 1 APPROVED gate independent GPT-6.3-Astra 1f6126614e73907cb1218cf575898f5e5ef24397 5970ca1ec583
v: wave1-foundation 2 APPROVED full independent GPT-6.3-Astra 1f6126614e73907cb1218cf575898f5e5ef24397 5970ca1ec583
p: wave6-index 2 output,integration	test -f crates/zbrain/tests/ontology_apply.rs && cargo test -p zbrain --test ontology_apply
v: wave2-proposals 1 APPROVED gate independent GPT-6.3-Astra bb39cfbe71dd13c3513668a8e71170a2b8a4aa5a 31cd308aa75e
v: wave3-discovery 1 APPROVED gate independent GPT-6.3-Astra bb39cfbe71dd13c3513668a8e71170a2b8a4aa5a 0483d58cc3c7
v: wave4-mcp 1 APPROVED gate independent GPT-6.3-Astra bb39cfbe71dd13c3513668a8e71170a2b8a4aa5a f5b7f6d1f438
v: wave5-apply 1 APPROVED gate independent GPT-6.3-Astra bb39cfbe71dd13c3513668a8e71170a2b8a4aa5a 5469af3eb172
v: wave6-index 1 APPROVED gate independent GPT-6.3-Astra bb39cfbe71dd13c3513668a8e71170a2b8a4aa5a 5469af3eb172
v: wave7-acceptance 1 APPROVED gate independent GPT-6.3-Astra bb39cfbe71dd13c3513668a8e71170a2b8a4aa5a 89dacf37d90f
v: wave7-acceptance 2 APPROVED gate independent GPT-6.3-Astra 7a38e13ce99fe4e59b47a1d3d80381f14c3aa059 89dacf37d90f
v: wave1-foundation 3 APPROVED gate independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 5970ca1ec583
v: wave2-proposals 2 APPROVED gate independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 31cd308aa75e
v: wave3-discovery 2 APPROVED gate independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 0483d58cc3c7
v: wave4-mcp 2 APPROVED gate independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 f5b7f6d1f438
v: wave5-apply 2 APPROVED gate independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 5469af3eb172
v: wave6-index 2 APPROVED gate independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 5469af3eb172
v: wave7-acceptance 3 APPROVED gate independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 89dacf37d90f
v: wave1-foundation 4 APPROVED full independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 5970ca1ec583
v: wave2-proposals 3 APPROVED full independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 31cd308aa75e
v: wave3-discovery 3 APPROVED full independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 0483d58cc3c7
v: wave4-mcp 3 APPROVED full independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 f5b7f6d1f438
v: wave5-apply 3 APPROVED full independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 5469af3eb172
v: wave6-index 3 APPROVED full independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 5469af3eb172
v: wave7-acceptance 4 APPROVED full independent GPT-6.3-Astra 0572c25279553f5d870065d2685f69e15d6daa31 89dacf37d90f
close: 0572c25279553f5d870065d2685f69e15d6daa31
---
# Auto Ontology v0.9

## Goal
- outcome: implement the Auto Ontology MVP end-to-end on branch `feat/auto-ontology-v0.9`: local ontology inspection, durable proposal lifecycle, verified discovery batches, five MCP endpoints, owner review, recoverable application, reindex publication, rollback, fixtures and documentation.
- success_signal: roadmap in-scope issues #48-#61, #63-#67 and #73 have executable acceptance evidence; the mission's synthetic end-to-end flow passes in isolated `ZBRAIN_HOME`; quality gates pass or pre-existing failures are explicitly distinguished.
- authority: user mission attached in root session `631c15228eb9487c8f2311c783fd359a`; user selected “Triển khai toàn bộ và được phép push branch/PR” on 2026-12-16. Roadmap #47 and specification PRs #76-#89/#91-#95/#101 are requirements/specifications, not implementation evidence.
- actors: workspace owner, external AI agents using MCP, Lead/integration agent, Scout/Verifier child agents.
- requirements:
  - R1 Foundation: registry v1 compatibility, optional workspace profiles, competency questions, ontology CLI inspection (ONT-01..04).
  - R2 Proposal engine: versioned proposal format, deterministic diff, validation/conflicts, durable workspace-local storage (ONT-05..08).
  - R3 Discovery: verified snapshots, deterministic bounded batches, agent extraction contract, resumable idempotent campaign state (ONT-09..12).
  - R4 MCP: `ontology_status`, `ontology_begin`, `ontology_next`, `ontology_submit`, `ontology_diff` with schemas and workspace validation; never approval/apply through MCP (ONT-13..14).
  - R5 Owner review/recovery: local digest-bound confirmation, concurrency/stale protection, recovery journal, safe application, revision history and rollback (ONT-16..19).
  - R6 Index integration: publish/rebuild after application, recover interrupted apply/reindex, prevent stale trusted reads, alias retrieval (ONT-20).
  - R7 Regression/acceptance: isolated synthetic fixtures, trust-boundary and crash tests, complete end-to-end demo, documentation and quality gates (ONT-26).
- non-goals: exactly the v0.9.0 mission non-goals: no hosted inference, automatic approval/trust promotion, cross-workspace federation, external graph database, OWL/RDF reasoner, mandatory embeddings, background scheduling, production deployment, release/tag/merge, or unrelated refactor.

## Phases and Verification
- approach: implement serially in dependency order on `feat/auto-ontology-v0.9`, using small coherent commits per wave. Delegate only independent read-only scouting/review or clearly owned fixture/docs work; integrate in the root worktree. Keep draft spec PRs intact. Use isolated temp `ZBRAIN_HOME` and temp `XDG_CONFIG_HOME` for every runtime test.
- constraints:
  - Rust-native core; no Bun/Node/TypeScript in zbrain runtime.
  - Workspace isolation is hard; reject foreign IDs and invalid paths.
  - Proposals and ontology metadata never become trusted evidence; signed claim content is never silently rewritten.
  - MCP must not expose approval or application.
  - No force push, no merge into master, no release/tag/deploy, no automatic issue close.
- risks:
  - Existing registry is a trust input; any new file read by `reindex` must update `manifest.rs`, `index_state.rs`, `index.rs` trust-input logic and staleness tests.
  - Claim `zbrain.about` edits can affect canonical signed/digest behavior; implementation must preserve verified signatures or avoid rewriting signed content.
  - Recovery/journal semantics touch trust and indexing and need focused fault-injection tests.
- recovery: revert branch commits; master remains unchanged.
- phase_slug: `wave1-foundation`
  status: in-progress
  - goal: R1 | depends_on: none
  - surfaces: `crates/zbrain/src/ontology.rs`, `eval.rs`, `cli.rs`, `lint.rs`, ontology tests/docs | avoided: trusted claim mutation paths beyond read/validation
  - escalate_when: requirements force schema migration or global preferences, both explicitly out of scope
  - tasks: implement profile parser/defaults; competency fixture parser/evaluator; `zbrain ontology status|init|validate`; compatibility tests and docs.
  - phase check: `test -f crates/zbrain/tests/ontology_cli.rs && cargo test -p zbrain --test ontology_cli`
- phase_slug: `wave2-proposals`
  status: planned
  - goal: R2 | depends_on: wave1-foundation
  - surfaces: new proposal module(s), `ontology.rs`, `coordination.rs`, proposal storage/tests | avoided: canonical wiki writes and reindex publication
  - escalate_when: proposal semantics require changing signed claim bodies automatically, which mission forbids
  - tasks: proposal schema/parser; deterministic diff/preview; combined-registry validation; durable lifecycle storage; stale/duplicate input handling.
  - phase check: `test -f crates/zbrain/tests/ontology_proposals.rs && cargo test -p zbrain --test ontology_proposals`
- phase_slug: `wave3-discovery`
  status: planned
  - goal: R3 | depends_on: wave2-proposals
  - surfaces: `campaign.rs`, trust scan/verification seams, discovery state/tests | avoided: raw evidence export and model-provider integration
  - escalate_when: verified snapshots cannot reuse trust scan without weakening verification
  - tasks: verified snapshot; deterministic cursors and byte limits; structured extraction contract; checkpoints/retry/idempotency/change detection.
  - phase check: `test -f crates/zbrain/tests/ontology_discovery.rs && cargo test -p zbrain --test ontology_discovery`
- phase_slug: `wave4-mcp`
  status: planned
  - goal: R4 | depends_on: wave3-discovery
  - surfaces: `mcp/gateway.rs`, `mcp/protocol.rs`, protocol tests/docs | avoided: approval/apply tools
  - escalate_when: MCP protocol changes would break existing clients or stateless revision behavior
  - tasks: implement five tool schemas/handlers, structured errors, workspace/cursor ownership validation, protocol tests, example workflow.
  - phase check: `test -f crates/zbrain/tests/ontology_mcp.rs && cargo test -p zbrain --test ontology_mcp`
- phase_slug: `wave5-apply`
  status: planned
  - goal: R5 | depends_on: wave4-mcp
  - surfaces: CLI proposal review/apply/rollback, coordination locking, recovery journal/history, tests | avoided: MCP apply or unattended approval
  - escalate_when: owner confirmation cannot remain local/explicit or journal recovery conflicts with existing lifecycle locking
  - tasks: implement ONT-19 concurrency first, then owner review, recoverable application, revision history/rollback.
  - phase check: `test -f crates/zbrain/tests/ontology_apply.rs && cargo test -p zbrain --test ontology_apply`
- phase_slug: `wave6-index`
  status: planned
  - goal: R6 | depends_on: wave5-apply
  - surfaces: `index.rs`, `index_state.rs`, `manifest.rs`, `map.rs`, index recovery tests | avoided: embedding migration
  - escalate_when: a new index trust input cannot be represented without changing the existing fail-closed contract
  - tasks: publish reindex after apply, recover interrupted apply/reindex, prevent stale results, verify alias retrieval and rollback behavior.
  - phase check: `test -f crates/zbrain/tests/ontology_index_recovery.rs && cargo test -p zbrain --test ontology_index_recovery`
- phase_slug: `wave7-acceptance`
  status: planned
  - goal: R7 | depends_on: wave6-index
  - surfaces: regression fixtures, end-to-end acceptance test, user docs, final quality-gate evidence | avoided: real user workspaces
  - escalate_when: quality gates expose pre-existing failures that cannot be separated from regressions
  - tasks: synthetic fixture matrix, crash/trust/cross-workspace/MCP coverage, end-to-end scenario, docs, final verification, independent verifier, Vietnamese report.
  - phase check: `test -f crates/zbrain/tests/ontology_acceptance.rs && cargo test -p zbrain --test ontology_acceptance`

## Log
- 2026-12-16T15:58:12Z — wave1-foundation — start — start wave1 foundation: ontology compatibility, profile, competency questions, CLI inspection
- 2026-12-16T15:58:12Z — plan — decision — baseline: 9a7cf62c94e1423f04ddedc7675a9aad1b5df4e9 test -f crates/zbrain/tests/ontology_cli.rs && cargo test -p zbrain --test ontology_cli rc=1
- 2026-12-16T16:06:58Z — wave1-foundation — done — wave1 foundation implemented at 6f409d0 placeholder; ontology_cli integration proof 5/5 pass; unit ontology 8/8 pass; clippy -D warnings pass; changed cli/ontology/eval/query/docs/tests
- 2026-12-16T16:07:03Z — wave1-foundation — decision — correction: wave1 implementation commit is 810ddfbcdfeb6be204f6de95cdd3a2d51da8b2a3; previous done entry named an incorrect placeholder SHA, while its test evidence was run on 810ddfb
- 2026-12-16T16:15:17Z — wave1-foundation — decision — independent verifier at 0959b88 found 5 reproducible defects; fixed in 2c4b997 with regression coverage: blocked query cannot pass competency, strict query-compatible as_of validation, unknown fields invalidate entries, atomic init publication, non-regular ontology paths fail closed; focused ontology_cli 8/8 pass and clippy -D warnings pass
- 2026-12-16T16:15:17Z — plan — decision — process deviation: zhrn release installer failed attestation verification, so this session uses locally built zhrn dev binary 0.0.0-dev only for plan bookkeeping; it is not a zbrain runtime dependency
- 2026-12-16T16:34:17Z — wave2-proposals — start — start wave2 proposal engine: versioned format, deterministic diff, validation, durable storage
- 2026-12-16T17:31:40Z — wave2-proposals — done — wave2 proposals implemented through 5f919b4 and hardened through 2b6792d; ontology_proposals integration proof 17/17 pass; clippy -D warnings pass; changed ontology_proposal storage/preview/validation and focused tests
- 2026-12-16T17:31:40Z — wave3-discovery — done — wave3 discovery implemented at d490ec6 and hardened through 2b6792d; ontology_discovery integration proof 12/12 pass; snapshot digest, exact prefix, canonical acknowledgement and stale invalidation covered
- 2026-12-16T17:31:40Z — wave4-mcp — done — wave4 MCP implemented at 36c3dd2 and hardened at 2b6792d; ontology_mcp integration proof 5/5 pass; compact one-line successful tool frames and empty discovery submissions covered; no approve/apply MCP tools exist
- 2026-12-16T17:31:40Z — wave5-apply — done — wave5 owner review/apply/rollback implemented at fe4d688; ontology_apply integration proof 10/10 pass including digest-bound review, same-base stale rejection, interrupted recovery, rollback conflict and missing-registry rollback; clippy -D warnings pass
- 2026-12-16T17:31:40Z — wave6-index — done — wave6 index publication/recovery integrated at fe4d688; ontology_apply proof covers post-apply alias retrieval, failed rebuild fail-closed behavior and explicit rebuild recovery; apply/rollback rebuild after canonical journal publication
- 2026-12-16T18:07:02Z — wave7-acceptance — decision — verifier remediation continued at f6536f3: rollback exact claim paths/preimage integrity, locked owner review, rendered registry validation, reserialized checkpoint validation and pending-transition closure; full workspace tests pass

## Current State and Next Action
- lifecycle_status: in-progress
- blockers: independent Wave 1 review and phase gate remain open
- open_items: integrate any Wave 1 verifier findings; implement wave2-proposals.
- exact_next_action: work full phase wave2-proposals
