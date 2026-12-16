# ONT-12 Resumable discovery

Draft design for [issue #59](https://github.com/tinhtute/zbrain/issues/59). Implementation pending.

Roadmap #47 · Discovery

## Goal
Resume interrupted work without duplicate edits.

## Non-goals
Background scheduling.

## Tasks
- [ ] Checkpoint acknowledged batches.
- [ ] Detect source changes and retry submissions by key.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: campaign.rs, coordination.rs.

## Dependencies
ONT-08 (#55), ONT-10 (#57), ONT-11 (#58)

## Acceptance criteria
Replaying an acknowledged batch produces one proposal and a changed source invalidates its cursor.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
