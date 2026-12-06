# ADR 0003: Batch approval of drafts

- Status: Accepted
- Date: 2026-12-05
- Deciders: owner (decided 2026-12-05, see Decision)
- Plan: `.monows/plans/completed/lean-from-knowledge-wiki.md` R8 (ADR only, no code in this wave)
- Review: read-only architect review, 2026-12-05, at `74008f8`

## Problem

The knowledge-wiki flow writes many draft claims for each document. Today the
owner approves them one at a time: `claim approve <id>` once per claim, or
one MCP challenge per claim. As drafts multiply, owner time is the main cost.
This ADR decides whether, and how, one owner session may approve several
drafts.

## What exists today

- `confirm_signing_batch` (`cli.rs`) shows the list once and asks for one
  16-hex suffix of a combined digest. It is used only by `key init` and
  `claim resign`, so only for claims that are already approved.
- A batch challenge already exists that walks the drafts one at a time:
  `prepare_batch_challenge` → `run_grant_batch` (one suffix or `skip` per
  item, one token) → `apply_challenge_batch` (`approval.rs`). Tests cover
  it, but no production path creates it: MCP `claim_lifecycle` has no
  `items` input. `docs/trusted-agent-gateway-spec.md` describes a batch
  `prepare` that the code does not offer (docs drift).
- The single-claim ceremony does not show content either: `run_grant` prints
  only the digest. What the owner contributes today is one deliberate act per
  id. Reviewing content is not part of the ceremony.

## Invariants any batch design keeps

1. The per-claim signature message `zbrain.approval/v2` is unchanged.
2. The key stays outside `ZBRAIN_HOME`. Checks fail closed, and the key is
   checked before a challenge is prepared.
3. A TTY is required to show the owner is present.
4. Every grant is owner-signed `zbrain.grant/v1` and binds the granted and
   skipped lists.
5. Only drafts can be approved. Each item's digest is checked again at apply,
   under the workspace lock.
6. Legacy approved claims are signed only at `key init`. No batch path takes
   a non-draft.
7. A token is used once: the challenge lasts 15 minutes and the token 5 minutes.
8. The action digest binds the workspace and the order of the items.
9. A missing or invalid key fails before the token is consumed.

## Options

| | Option | Owner cost | New trust meaning |
|---|---|---|---|
| A | Keep one approval per claim | N calls, N prepares, N suffixes | none |
| B | Combined digest over N drafts, one suffix, a signature per claim | O(1) | "I saw this list" replaces "I acted on this id" |
| C | Wire up the existing batch that walks drafts one by one | 1 prepare, 1 token, N suffixes or `skip` | none (already specified and tested against forged grants) |
| D | Show each item's content (title, excerpt, evidence) with y/skip, then one combined suffix; optionally cap N or allow only evidence-backed drafts | close to O(1) | a cap or basis policy is needed |
| E | Signed batch manifest bound into every claim's signature | O(1) | changes the v2 message; needs a later amendment to ADR 0002 |
| F | Emit fewer, coarser drafts per document upstream (wave-2 ingest) | lower N | none |

## Strongest counterargument against B

The 2026-11-17 amendment to ADR 0002 removed open-ended `claim resign`
because "the ceremony list was the only control". B would make list-only
signing permanent and apply it to drafts, which agents write by design. One
suffix proves the owner read one hex string, not N claims. Each claim would
still carry a signature indistinguishable from an individual approval, so
cleaning up after a bad batch means digging through challenge files.

## Findings to fix before any batch ships

- **Batch apply burns the token before validating.**
  `apply_challenge_batch` consumes the token, then runs evidence and
  reference validation and signing for each item, committing items one by
  one. One bad item burns the token, and a crash leaves only the first items
  approved. This breaks invariant 9 for batches. Validation must run before
  `consume_unlocked`.
- **A demoted claim may get past the draft check (unverified).** Approve checks
  only `status == draft`. Whether a draft that carries earlier approve
  transitions or a stale signature is rejected has not been checked.

## Reversal conditions

- If owner cost is mostly per-call overhead (calls, prepares, token windows)
  and not typing the suffixes, choose C.
- If drafts can be checked mechanically (evidence-backed, with
  digest-bound spans), choose D, or B limited to those drafts.
- B only if the owner states that the TTY means presence only, and only
  owner-run tools can build a batch (no batch built through MCP or a campaign).
- If wave-2 ingest yields about 5 or fewer drafts per document, A or C is enough.

## Decision

Owner, 2026-12-05: **option C**. Batch approval of drafts reuses the existing
per-item batch challenge: `prepare_batch_challenge` → `run_grant_batch` →
`apply_challenge_batch`, exposed through the CLI and MCP `claim_lifecycle`
`items`. The owner gets one prepare, one token and one TTY session, and still
gives a suffix or `skip` for every item. No new trust semantics.

Before C ships, two preconditions must hold:
1. Batch apply validates every item (evidence, references, signing
   readiness) before `consume_unlocked`, and a test shows one bad item does
   not burn the token.
2. A test shows approve rejects a draft that carries earlier approve
   transitions or a signature, or the check is added.

Implementation is a later plan; this wave is ADR only.
