# ONT-21 Bounded graph traversal

Draft design for [issue #68](https://github.com/tinhtute/zbrain/issues/68). Implementation pending.

Roadmap #47 · Retrieval

## Goal
Retrieve candidate claims through subject relationships.

## Non-goals
Unbounded graph reasoning.

## Tasks
- [ ] Limit depth and fan-out with visited IDs.
- [ ] Revalidate candidate claims through trusted retrieval.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: query.rs, search.rs, index.rs.

## Dependencies
ONT-20 (#67)

## Acceptance criteria
Two-hop fixture returns only in-scope verified claims with stable order and no duplicates.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
