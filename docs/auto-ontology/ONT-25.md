# ONT-25 Reader proposal review

Draft design for [issue #72](https://github.com/tinhtute/zbrain/issues/72). Implementation pending.

Roadmap #47 · Reader

## Goal
Inspect proposal differences and history locally.

## Non-goals
Web confirmation or mutation routes.

## Tasks
- [ ] Display redacted changes and conflicts.
- [ ] Show stale and reverted states.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: view/data.rs, view/page.rs.

## Dependencies
ONT-08 (#55), ONT-18 (#65), ONT-23 (#70)

## Acceptance criteria
Reader exposes no apply action and never displays another workspace proposal.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
