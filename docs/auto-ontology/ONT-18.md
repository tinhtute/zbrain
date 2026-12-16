# ONT-18 History and rollback

Draft design for [issue #65](https://github.com/tinhtute/zbrain/issues/65). Implementation pending.

Roadmap #47 · Owner review and recovery

## Goal
Reverse a specific applied revision safely.

## Non-goals
Resetting unrelated user edits.

## Tasks
- [ ] Record affected before and after values.
- [ ] Check intervening changes before restoring and reindexing.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: transition.rs, paths.rs.

## Dependencies
ONT-17 (#64), ONT-20 (#67)

## Acceptance criteria
Round trip restores prior links and a conflicting later edit prevents blind rollback.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
