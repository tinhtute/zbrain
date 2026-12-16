# ONT-10 Discovery batches

Draft design for [issue #57](https://github.com/tinhtute/zbrain/issues/57). Implementation pending.

Roadmap #47 · Discovery

## Goal
Fit snapshots into agent input budgets.

## Non-goals
Selecting an LLM.

## Tasks
- [ ] Define stable cursors and byte limits.
- [ ] Handle oversized records explicitly.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: campaign.rs.

## Dependencies
ONT-09 (#56)

## Acceptance criteria
Paging returns each eligible ID once and flags oversized input without silent truncation.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
