# ONT-20 Index publication and recovery

Draft design for [issue #67](https://github.com/tinhtute/zbrain/issues/67). Implementation pending.

Roadmap #47 · Retrieval

## Goal
Keep search and graph aligned with applied changes.

## Non-goals
Embedding migration.

## Tasks
- [ ] Rebuild derived state after apply.
- [ ] Recover or block reads on rebuild failure.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: index.rs, index_state.rs, map.rs.

## Dependencies
ONT-17 (#64)

## Acceptance criteria
New aliases resolve after success and failed rebuild never serves stale trusted results.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
