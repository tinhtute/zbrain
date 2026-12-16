# ONT-19 Concurrency and stale proposals

Draft design for [issue #66](https://github.com/tinhtute/zbrain/issues/66). Implementation pending.

Roadmap #47 · Owner review and recovery

## Goal
Prevent stale writes during concurrent review.

## Non-goals
Distributed locking.

## Tasks
- [ ] Check workspace generation and source digests under lock.
- [ ] Define lock ordering for recovery and indexing.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: coordination.rs, manifest.rs.

## Dependencies
ONT-08 (#55)

## Acceptance criteria
Two writers on the same base cannot both apply divergent edits.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
