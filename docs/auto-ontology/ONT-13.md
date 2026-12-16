# ONT-13 MCP discovery endpoints

Draft design for [issue #60](https://github.com/tinhtute/zbrain/issues/60). Implementation pending.

Roadmap #47 · MCP

## Goal
Start discovery from OpenBot or T3 Code.

## Non-goals
Agent approval.

## Tasks
- [ ] Expose ontology_status, ontology_begin and ontology_next.
- [ ] Validate workspace and cursor ownership.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: mcp/gateway.rs, mcp/protocol.rs.

## Dependencies
ONT-04 (#51), ONT-10 (#57), ONT-11 (#58)

## Acceptance criteria
A stdio client reads one batch and a cursor from another workspace fails.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
