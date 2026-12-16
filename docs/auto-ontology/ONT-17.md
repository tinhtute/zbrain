# ONT-17 Recoverable application

Draft design for [issue #64](https://github.com/tinhtute/zbrain/issues/64). Implementation pending.

Roadmap #47 · Owner review and recovery

## Goal
Apply reviewed subject links while preserving claim integrity.

## Non-goals
Rewriting claim bodies.

## Tasks
- [ ] Stage registry and about edits with a recovery journal.
- [ ] Verify signed content before publishing.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: transition.rs, claims.rs.

## Dependencies
ONT-16 (#63), ONT-19 (#66)

## Acceptance criteria
Fault injection between file writes recovers a consistent snapshot and existing signatures still verify.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
