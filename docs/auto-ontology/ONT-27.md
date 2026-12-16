# ONT-27 Retrieval comparison

Draft design for [issue #74](https://github.com/tinhtute/zbrain/issues/74). Implementation pending.

Roadmap #47 · Evaluation

## Goal
Measure the effect of ontology on retrieval.

## Non-goals
Claiming gains without measurements.

## Tasks
- [ ] Compare identical held-out questions with and without metadata.
- [ ] Report recall, unsupported answers and gaps.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: eval.rs, tests/eval_suite.rs.

## Dependencies
ONT-03 (#50), ONT-21 (#68), ONT-26 (#73)

## Acceptance criteria
Report includes per-question deltas and fails on any new unsupported trusted answer.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
