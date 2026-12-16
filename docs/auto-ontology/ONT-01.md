# ONT-01 Registry v1 compatibility

Draft design for [issue #48](https://github.com/tinhtute/zbrain/issues/48). Implementation pending.

Roadmap #47 · Foundation

## Goal
Keep existing registries readable.

## Non-goals
Schema migration.

## Tasks
- [ ] Document six kinds and link fields.
- [ ] Freeze malformed and missing file behavior.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: ontology.rs.

## Dependencies
None

## Acceptance criteria
Missing registry yields zero subjects and v1 fixtures resolve the same aliases.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
