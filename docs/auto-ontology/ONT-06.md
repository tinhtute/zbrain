# ONT-06 Deterministic proposal diff

Draft design for [issue #53](https://github.com/tinhtute/zbrain/issues/53). Implementation pending.

Roadmap #47 · Proposal engine

## Goal
Show the exact impact before review.

## Non-goals
Writing canonical files.

## Tasks
- [ ] Sort operations by target and field.
- [ ] Separate no-ops from modified links.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: ontology.rs.

## Dependencies
ONT-05 (#52)

## Acceptance criteria
Equivalent input order yields identical output and duplicate links produce no change.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
