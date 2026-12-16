# ONT-28 Recovery and compatibility gate

Draft design for [issue #75](https://github.com/tinhtute/zbrain/issues/75). Implementation pending.

Roadmap #47 · Evaluation

## Goal
Verify end-to-end behavior before release.

## Non-goals
Publishing a release.

## Tasks
- [ ] Exercise concurrent edits, interrupted rebuilds and rollback.
- [ ] Run CLI, MCP and reader regression suites on macOS and Linux.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: tests/mcp_stale_and_legacy.rs, tests/view_trust.rs.

## Dependencies
ONT-14 (#61), ONT-15 (#62), ONT-18 (#65), ONT-22 (#69), ONT-24 (#71), ONT-25 (#72), ONT-27 (#74)

## Acceptance criteria
CI evidence covers legacy workspace reads, interrupted apply, no cross-workspace leaks and successful rollback.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
