# ONT-09 Verified discovery snapshot

Draft design for [issue #56](https://github.com/tinhtute/zbrain/issues/56). Implementation pending.

Roadmap #47 · Discovery

## Goal
Give agents bounded input from verified claims.

## Non-goals
Raw evidence export.

## Tasks
- [ ] Resolve a single workspace and verify freshness.
- [ ] Bind claim digests and lifecycle status to snapshot.
- [ ] Add a focused regression test for the acceptance criteria.

## Integration points
Zbrain Rust crate: trust.rs, campaign.rs.

## Dependencies
ONT-02 (#49), ONT-05 (#52)

## Acceptance criteria
Draft, revoked and superseded fixtures never appear in the batch.

## Constraints
Keep workspace boundaries explicit. Subject metadata is advisory. Only verified claims may support trusted answers. No model calls in the Rust core.
