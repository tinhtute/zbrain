---
zhrn-plan: 1
lane: tiny
phase: fresh-rerun
p: fresh-rerun 1 output	rg -n 'Any new file .reindex. reads is a trust input' AGENTS.md && cargo test -p zbrain --test slim_graph
---
---
lane: tiny
status: active
---
# Harness improvement — trust-inputs
## Baseline
- representative job: a swarm unit adds a file that `zbrain reindex` reads (slim-graph-p1 added `ontology/subjects.yaml`).
- accepted outcome: the new input is part of the trust-input manifest, so editing, creating or deleting it makes `ask` fail closed until reindex.
- concrete failure and evidence: `070d7ec` merged with the registry outside the manifest. The engineer's PASS and the integrator check missed it; only the independent verifier flagged it. The first fix updated only `manifest.rs` and broke 4 slim_graph tests plus the golden eval, because `index_state.rs` and `index.rs` `is_trust_input_path` must agree. Fixed in `9a61e31` and `6426edc`.
- human steering required: none; the fix took integrator rework after the verifier report.
- worker / revision / tools: engineer (opus) plus integrator (tui), Claude Code, session ac3a41f2.

## Gap owner
- earliest gap: context
- assigned owner: consumer repo (AGENTS.md Trust Rules)

## Intervention
```
If one AGENTS.md Trust Rules line names the three sync points and the
edit/create/delete staleness tests, then a fresh agent that adds a reindex
input will register it as a trust input and add the staleness tests in
the same diff, because AGENTS.md is loaded in every session and verifiers
read it when they judge a diff.
Evidence that would weaken this: a later unit adds a reindex input and still
leaves it out of the manifest, or the verifier does not check it.
Maintenance owner and removal condition: repo owner; remove the line if a
check enforces it (e.g. rebuild reads go through a manifest-recording reader).
```
## Native proof
- command: `rg -n 'Any new file .reindex. reads is a trust input' AGENTS.md && cargo test -p zbrain --test slim_graph`
- result: AGENTS.md:54 has the line; slim_graph 13/13 pass; `git diff --check` is clean. This proves only that the line exists and the covered tests pass. Whether it changes behavior waits for a fresh rerun.

## Fresh rerun
- different session: no
- Decision: pending fresh rerun
- comparison:

## Phases
- phase_slug: `fresh-rerun`
  - phase check: `rg -n 'Any new file .reindex. reads is a trust input' AGENTS.md && cargo test -p zbrain --test slim_graph`
