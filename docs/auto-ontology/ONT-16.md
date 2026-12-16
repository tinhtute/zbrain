# ONT-16 Owner review

Draft design for [issue #63](https://github.com/tinhtute/zbrain/issues/63). Implementation pending.

Roadmap #47 · Owner review and recovery

## Goal
Bind local confirmation to the reviewed changes.

## Non-goals
Unattended approval.

## Tasks
- [ ] Display sources and exact diff.
- [ ] Bind confirmation to workspace and proposal digest.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: cli.rs, approval.rs.

## Dependencies
ONT-06 (#53), ONT-07 (#54), ONT-08 (#55)

## Acceptance criteria
Rejection writes no canonical changes and an edited proposal requires fresh review.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
