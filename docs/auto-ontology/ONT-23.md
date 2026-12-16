# ONT-23 Reader subject directory

Draft design for [issue #70](https://github.com/tinhtute/zbrain/issues/70). Implementation pending.

Roadmap #47 · Reader

## Goal
Browse workspace subjects and aliases.

## Non-goals
Browser writes.

## Tasks
- [ ] Render a scoped directory with counts.
- [ ] Handle empty and stale states.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: view/data.rs, view/page.rs.

## Dependencies
ONT-04 (#51), ONT-20 (#67)

## Acceptance criteria
Empty state is visible and malicious label text is escaped.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
