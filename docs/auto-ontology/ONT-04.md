# ONT-04 Ontology CLI inspection

Draft design for [issue #51](https://github.com/tinhtute/zbrain/issues/51). Implementation pending.

Roadmap #47 · Foundation

## Goal
Expose registry health locally.

## Non-goals
Applying proposals.

## Tasks
- [ ] Specify status and validate output.
- [ ] Make init explicit and repeatable.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: cli.rs, lint.rs.

## Dependencies
ONT-01 (#48), ONT-02 (#49)

## Acceptance criteria
Status writes nothing and a second init preserves existing files.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
