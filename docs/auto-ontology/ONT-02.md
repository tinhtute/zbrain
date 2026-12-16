# ONT-02 Workspace profiles

Draft design for [issue #49](https://github.com/tinhtute/zbrain/issues/49). Implementation pending.

Roadmap #47 · Foundation

## Goal
Scope discovery rules to one workspace.

## Non-goals
Global preferences.

## Tasks
- [ ] Define optional profile defaults.
- [ ] Validate allowed kinds against v1.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: ontology.rs, paths.rs.

## Dependencies
ONT-01 (#48)

## Acceptance criteria
Two workspaces can select different kinds without changing each other.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
