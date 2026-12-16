# ONT-26 Regression fixtures

Draft design for [issue #73](https://github.com/tinhtute/zbrain/issues/73). Implementation pending.

Roadmap #47 · Evaluation

## Goal
Protect legacy behavior and trust boundaries.

## Non-goals
Using private workspace data.

## Tasks
- [ ] Add synthetic registry and lifecycle cases.
- [ ] Capture expected graph and search outputs.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: tests/slim_graph.rs, tests/trust_surfaces.rs.

## Dependencies
ONT-01 (#48), ONT-05 (#52)

## Acceptance criteria
Fixtures cover missing registry, duplicate aliases, historical scope and revoked claims in isolated homes.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
