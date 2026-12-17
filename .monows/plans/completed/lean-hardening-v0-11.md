---
zhrn-plan: 1
lane: high-risk
base: 87fd58c23145dbd79bdf9d0b3c4586b632c4a469 rc=1
phase: wave1-atomic-publication
phase: wave2-mcp-consolidation
after: wave2-mcp-consolidation wave1-atomic-publication
phase: wave3-lean-hardening-gate
after: wave3-lean-hardening-gate wave1-atomic-publication,wave2-mcp-consolidation
p: wave1-atomic-publication 1 output,unit,integration	test -f crates/zbrain/src/atomic.rs && cargo test -p zbrain --lib atomic
p: wave2-mcp-consolidation 1 output,unit,integration	cargo test -p zbrain --test ontology_query_mcp
p: wave3-lean-hardening-gate 1 output,integration	bash scripts/lean-baseline.sh
v: wave1-atomic-publication 1 APPROVED full independent gpt-6-3-astra 1607b2c0d75a13d8f44e42d24c2c21f177b69987 3e5cb96d3f96
v: wave2-mcp-consolidation 1 APPROVED full independent gpt-6-3-astra 655406d510a280f74f38e14b5f2e623feacab606 95ad9a97e6da
v: wave3-lean-hardening-gate 1 APPROVED full independent gpt-6-3-astra a87e1aefe32b7fbd6d7fe74a1d00256e42d0ef06 d2e5139f982b
close: a87e1aefe32b7fbd6d7fe74a1d00256e42d0ef06
---
# Lean hardening v0.11

## Goal
- outcome: reduce production complexity after the v0.9/v0.10 ontology growth while hardening crash-safe file publication and preserving all public behavior.
- success_signal: `scripts/lean-baseline.sh` reports lower `production_loc` than the post-merge baseline 34,569; atomic publication logic is centralized and covered by unit/integration tests; MCP behavior remains wire-compatible; full quality gates pass.
- authority: user selected “v0.11 hardening + lean consolidation (khuyến nghị)” in root session `631c15228eb9487c8f2311c783fd359a` on 2026-12-17.
- baseline: master `87fd58c23145dbd79bdf9d0b3c4586b632c4a469`, `production_loc=34569`, `cli_command_count=15`, `docs_drift_count=1`.

## Scope
- wave1-atomic-publication: centralize sibling temporary-file creation, write+fsync, atomic replace/create publication, optional no-follow flags, bounded temporary names, cleanup-on-error and final mode checks. Migrate claim/metadata/termination/generation/key/ontology creation/transition call sites where semantics match. Harden fixed temporary key writes against symlink/partial-write risks without changing final formats.
- wave2-mcp-consolidation: consolidate repeated MCP argument extraction/workspace resolution/output-result plumbing where exact wire compatibility is already test-covered. No schema, output ordering, error text or timeout changes.
- wave3-lean-hardening-gate: regenerate the lean baseline only after net reduction, run full tests, clippy, fmt, audit, build, smoke, diff-check and independent verification.

## Non-goals
- no feature removal, no trusted-memory semantic change, no public CLI/MCP output contract change;
- no merge, tag, release or deployment;
- no power-loss durability redesign beyond preserving/clarifying current process-crash guarantees;
- no metric gaming by deleting useful comments or moving production code without consolidation.

## Trust invariants
- canonical claims, evidence, keys, termination state and ontology registry formats remain byte-compatible;
- temporary files must be create-new, mode 0600 or stricter, fsynced before publication, and cleaned up on failure;
- create-only publication must never replace an existing target;
- workspace isolation and fail-closed index behavior remain unchanged.

## Validation strategy
- use focused unit/integration suites during waves, then full `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`, `cargo audit`, `make build`, `make smoke`, `git diff --check`, `cargo build --release`, and `bash scripts/lean-baseline.sh`;
- independent verifier required before close because the plan is high-risk and touches crash-safety primitives.
