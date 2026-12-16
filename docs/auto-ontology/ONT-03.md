# ONT-03 Competency questions

Draft design for [issue #50](https://github.com/tinhtute/zbrain/issues/50). Implementation pending.

Roadmap #47 · Foundation

## Goal
Express questions the workspace should answer.

## Non-goals
Model grading.

## Tasks
- [ ] Define expected claim IDs and expected gaps.
- [ ] Separate evaluation questions from discovery inputs.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: eval.rs.

## Dependencies
ONT-02 (#49)

## Acceptance criteria
A fixture accepts a historical answer and requires a gap for an unsupported current claim.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
