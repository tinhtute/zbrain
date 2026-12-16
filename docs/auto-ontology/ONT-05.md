# ONT-05 Proposal format

Draft design for [issue #52](https://github.com/tinhtute/zbrain/issues/52). Implementation pending.

Roadmap #47 · Proposal engine

## Goal
Represent a reviewable set of scoped edits.

## Non-goals
Deleting subjects or changing signed content.

## Tasks
- [ ] Define add subject, alias, relation and claim link operations.
- [ ] Bind source IDs and base digest.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: ontology.rs, claims.rs.

## Dependencies
ONT-01 (#48)

## Acceptance criteria
Unknown operations and references outside the workspace fail before staging.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
