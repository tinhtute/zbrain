# ONT-22 Coverage diagnostics

Draft design for [issue #69](https://github.com/tinhtute/zbrain/issues/69). Implementation pending.

Roadmap #47 · Retrieval

## Goal
Expose missing subject coverage and unresolved questions.

## Non-goals
Automatic claim generation.

## Tasks
- [ ] Count verified claims without subjects and unused subjects.
- [ ] Separate unanswered questions from factual claims.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: map.rs, lint.rs.

## Dependencies
ONT-03 (#50), ONT-20 (#67)

## Acceptance criteria
Fixture reports exact orphan counts and handles an empty workspace without division errors.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
