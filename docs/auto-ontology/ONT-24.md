# ONT-24 Reader relationship graph

Draft design for [issue #71](https://github.com/tinhtute/zbrain/issues/71). Implementation pending.

Roadmap #47 · Reader

## Goal
Distinguish navigation edges from evidence.

## Non-goals
Inferring proof from visual proximity.

## Tasks
- [ ] Show edge types and direction.
- [ ] Link to visible verified claims only.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: view/graph.rs, view/data.rs.

## Dependencies
ONT-21 (#68), ONT-23 (#70)

## Acceptance criteria
Graph fixture distinguishes part_of from depends_on and hides revoked claim content.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
