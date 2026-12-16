# ONT-15 MCP subject query

Draft design for [issue #62](https://github.com/tinhtute/zbrain/issues/62). Implementation pending.

Roadmap #47 · MCP

## Goal
Let agents inspect scoped navigation links.

## Non-goals
Elevating graph edges to trusted facts.

## Tasks
- [ ] Expose ontology_query with bounded traversal.
- [ ] Mark advisory links and identify supporting claims.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: mcp/gateway.rs, index.rs.

## Dependencies
ONT-01 (#48), ONT-21 (#68)

## Acceptance criteria
Unknown subjects return no matches and cyclic dependencies terminate within the limit.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
