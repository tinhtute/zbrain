# ONT-07 Conflict validation

Draft design for [issue #54](https://github.com/tinhtute/zbrain/issues/54). Implementation pending.

Roadmap #47 · Proposal engine

## Goal
Block ambiguous edits before review.

## Non-goals
Semantic truth judgments.

## Tasks
- [ ] Validate alias ownership and edge targets.
- [ ] Check part_of cycles on the combined registry.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: ontology.rs, lint.rs.

## Dependencies
ONT-05 (#52)

## Acceptance criteria
A cycle across two operations and a colliding alias both block application.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
