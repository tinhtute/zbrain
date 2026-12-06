# Documentation

The authored documentation map for this repository. Every hand-written document
should be reachable from this page.

`zharness init` wrote this file once, because it was absent. It is yours now —
the harness never refreshes, overwrites, or deletes it.

## Where to go

| You want to | Read |
|---|---|
| Run a workflow stage | .monows/WORKFLOW.md, then the installed stage skill it names |
| Know why something is built the way it is | docs/decisions/README.md |
| Know what the project is and how it is gated | .monows/PROJECT.md |
| See what is being built right now | the active plan under .monows/plans/active/ (finished ones in .monows/plans/completed/) |
| Benchmark & eval baseline | docs/benchmark.md, docs/eval/queries.json, docs/eval/draft-precision.md, docs/eval/trust-integrity/, docs/proofs/ |

Add a row for each authored document as you write it.

## Ownership

Three classes. The class decides who is allowed to edit the file.

- **managed** — written by `zhrn install`/`zhrn update` and hash-tracked under
  `.zhrn/base/`. Covers .monows/WORKFLOW.md and the marked `ZHRN` block in
  AGENTS.md; `update` overwrites them, so edit outside the markers.
- **scaffold-once** — written by `zharness init` only when absent, then owned by
  you. Covers this file, docs/decisions/README.md, and
  docs/decisions/templates/decision.md.
- **authored** — written by hand, never embedded, never regenerated. Everything
  else under docs/.

An existing path under docs/ that is missing from this page is a defect in this
page.
