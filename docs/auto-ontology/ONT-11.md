# ONT-11 Agent extraction contract

Draft design for [issue #58](https://github.com/tinhtute/zbrain/issues/58). Implementation pending.

Roadmap #47 · Discovery

## Goal
Constrain external agent suggestions to supported edits.

## Non-goals
Executing instructions embedded in evidence.

## Tasks
- [ ] Specify request and response examples.
- [ ] Require source references and preserve historical scope.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: campaign.rs, ontology.rs.

## Dependencies
ONT-05 (#52), ONT-09 (#56)

## Acceptance criteria
Foreign IDs and invented kinds are rejected and a historical example keeps its scope.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
