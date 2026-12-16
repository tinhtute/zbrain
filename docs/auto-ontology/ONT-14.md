# ONT-14 MCP submission and preview

Draft design for [issue #61](https://github.com/tinhtute/zbrain/issues/61). Implementation pending.

Roadmap #47 · MCP

## Goal
Let agents submit candidates and inspect changes.

## Non-goals
Applying via MCP.

## Tasks
- [ ] Expose ontology_submit and ontology_diff.
- [ ] Return structured validation errors.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: mcp/gateway.rs, mcp/protocol.rs.

## Dependencies
ONT-08 (#55), ONT-12 (#59), ONT-13 (#60)

## Acceptance criteria
A valid submission returns a stable diff and malformed input leaves registry bytes unchanged.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
