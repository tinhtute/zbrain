# ONT-08 Proposal storage

Draft design for [issue #55](https://github.com/tinhtute/zbrain/issues/55). Implementation pending.

Roadmap #47 · Proposal engine

## Goal
Keep pending work isolated from trusted retrieval.

## Non-goals
Modifying wiki or index.

## Tasks
- [ ] Persist workspace-local proposals with restricted permissions.
- [ ] Record transitions and reject invalid state changes.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: paths.rs, coordination.rs.

## Dependencies
ONT-05 (#52), ONT-06 (#53), ONT-07 (#54)

## Acceptance criteria
Restart preserves pending proposals and staging leaves ask results unchanged.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
