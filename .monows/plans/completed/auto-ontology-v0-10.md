---
zhrn-plan: 1
lane: high-risk
base: 1b07ab381c41001be96dc1bb73312d61f6225ecf rc=1
phase: wave1-traversal
phase: wave2-coverage-directory
after: wave2-coverage-directory wave1-traversal
phase: wave3-mcp-query
after: wave3-mcp-query wave1-traversal
phase: wave4-reader-review
after: wave4-reader-review wave2-coverage-directory,wave3-mcp-query
phase: wave5-retrieval-comparison
after: wave5-retrieval-comparison wave1-traversal
phase: wave6-recovery-gate
after: wave6-recovery-gate wave4-reader-review,wave5-retrieval-comparison
p: wave1-traversal 1 output,unit,integration	test -f crates/zbrain/tests/ontology_traversal.rs && cargo test -p zbrain --test ontology_traversal
p: wave2-coverage-directory 1 output,unit,integration	test -f crates/zbrain/tests/ontology_coverage.rs && cargo test -p zbrain --test ontology_coverage	test -f crates/zbrain/tests/view_ontology_directory.rs && cargo test -p zbrain --test view_ontology_directory
p: wave3-mcp-query 1 output,unit,integration	test -f crates/zbrain/tests/ontology_query_mcp.rs && cargo test -p zbrain --test ontology_query_mcp
p: wave4-reader-review 1 output,unit,integration	test -f crates/zbrain/tests/view_ontology_graph.rs && cargo test -p zbrain --test view_ontology_graph	test -f crates/zbrain/tests/view_ontology_proposals.rs && cargo test -p zbrain --test view_ontology_proposals
p: wave5-retrieval-comparison 1 output,integration	test -f crates/zbrain/tests/ontology_retrieval_comparison.rs && cargo test -p zbrain --test ontology_retrieval_comparison
p: wave6-recovery-gate 1 output,integration	cargo test --workspace	make smoke
v: wave1-traversal 1 APPROVED gate independent gpt-6-3-astra b871a398d5c0a8c5682e3913ea06dface4f9b01e c446d0913109
v: wave2-coverage-directory 1 APPROVED gate independent gpt-6-3-astra e357344422df847773a3d1e62346d6670bb020bc 07307e69b940
v: wave3-mcp-query 1 APPROVED gate independent gpt-6-3-astra d983b447c83738291c9dfbe42671f0bb1a50f4a6 094fd1808150
v: wave5-retrieval-comparison 1 APPROVED gate independent gpt-6-3-astra 5423a9583284d43ae0e69bf0b3099adf2d5fe67f 97b45605a9a2
v: wave4-reader-review 1 APPROVED gate independent gpt-6-3-astra 22ff8766a4efc0c0f3e53587f6de677e721ac4fc b8ca3c052d7f
v: wave6-recovery-gate 1 APPROVED gate independent gpt-6-3-astra a78a2dae72d60f6221dc2d63b6625598b828faef fa048a65fabe
v: wave1-traversal 2 APPROVED full independent gpt-6-3-astra a78a2dae72d60f6221dc2d63b6625598b828faef c446d0913109
v: wave2-coverage-directory 2 APPROVED full independent gpt-6-3-astra a78a2dae72d60f6221dc2d63b6625598b828faef 07307e69b940
v: wave3-mcp-query 2 APPROVED full independent gpt-6-3-astra a78a2dae72d60f6221dc2d63b6625598b828faef 094fd1808150
v: wave4-reader-review 2 APPROVED full independent gpt-6-3-astra a78a2dae72d60f6221dc2d63b6625598b828faef b8ca3c052d7f
v: wave5-retrieval-comparison 2 APPROVED full independent gpt-6-3-astra a78a2dae72d60f6221dc2d63b6625598b828faef 97b45605a9a2
v: wave6-recovery-gate 2 APPROVED full independent gpt-6-3-astra a78a2dae72d60f6221dc2d63b6625598b828faef fa048a65fabe
close: a78a2dae72d60f6221dc2d63b6625598b828faef
---
# Auto Ontology v0.10

## Goal
- outcome: implement the remaining v0.10 ontology roadmap on branch `feat/ontology-v0.10`: bounded graph traversal, coverage diagnostics, read-only subject directory and ontology graph/proposal review surfaces, MCP ontology query, retrieval comparison, and the recovery/compatibility gate.
- success_signal: roadmap issues #62, #68-#72, #74-#75 (ONT-15, ONT-21-25, ONT-27-28) have executable acceptance evidence; default trusted retrieval semantics remain unchanged unless explicitly opted into; full quality gates pass.
- authority: user selected “Chấp thuận design recommendations và bắt đầu implement v0.10” in root session `631c15228eb9487c8f2311c783fd359a`; approved design decisions are copied below. Roadmap #47 and specification PRs #90/#96-#100/#102-#103 are requirements/specifications, not implementation evidence.
- actors: workspace owner, external AI agents using MCP, human reader using loopback viewer, Lead/integration agent, independent verifier.

## Approved design decisions
- D1 retrieval: do not change default `ask`/`memory_ask`; explicit opt-in ontology expansion only. Direct lexical hits stay first; expanded candidates append after direct hits, dedupe by claim id, deterministic order by graph depth then claim id, total capped by limit. Every expanded candidate is revalidated through trusted claim retrieval/termination/temporal validation. Subject traversal is undirected for navigation while edge direction remains visible in output.
- D2 coverage: extend additive `zbrain ontology status` with structured coverage and read-only lint warnings; no new trusted input. Unresolved questions mean gap-ledger entries unless implementation evidence shows an existing competency failure surface is strictly better.
- D3 reader separation: do not mix advisory ontology edges into `/w/<ws>/graph`; add read-only `/w/<ws>/ontology`, `/w/<ws>/ontology/graph`, and `/w/<ws>/ontology/proposals` routes.
- D4 proposal review redaction: reader displays proposal metadata/semantic diffs/status/digests/timestamps only; no mutation controls, no raw linked trusted claim bodies, no evidence content, no cross-workspace proposals.

## Requirements and phase mapping
- wave1-traversal: ONT-21 bounded graph traversal plus opt-in retrieval integration. Depth/fan-out limits, visited ids, cycles terminate, duplicates removed, unknown subjects no matches, every candidate revalidated through trusted retrieval.
- wave2-coverage-directory: ONT-22 coverage diagnostics and ONT-23 subject directory. Exact orphan counts, unused subjects, unresolved questions separate from factual claims, empty/stale state handling, malicious label escaping, no browser writes.
- wave3-mcp-query: ONT-15 `ontology_query` MCP inspection API built on traversal. Bounded traversal, unknown subjects no matches, cycles terminate, advisory output never promotes ontology metadata to trusted evidence.
- wave4-reader-review: ONT-24 advisory relationship graph and ONT-25 proposal review/history. Distinguish edge types/directions, link only visible verified claims, hide revoked claim content, show redacted conflicts/stale/reverted states, no apply action or cross-workspace proposal.
- wave5-retrieval-comparison: ONT-27 held-out comparison with/without metadata. Report recall, unsupported answers, gaps, per-question deltas; fail if ontology expansion creates a new unsupported trusted answer.
- wave6-recovery-gate: ONT-28 concurrent edits, interrupted rebuild/apply, rollback, CLI/MCP/reader regression suites, legacy workspace reads, no cross-workspace leaks.

## Non-goals
- merging, tagging, releasing, deploying, or installing the application;
- changing default `ask`/`memory_ask` retrieval semantics;
- exposing approval/apply/rollback through MCP or viewer;
- turning ontology registry/proposal metadata into trusted evidence;
- rewriting signed claim content silently or promoting proposals into approved claims;
- using real user workspace data in tests.

## Trust invariants
- workspace isolation remains hard; cross-workspace reads only through existing explicit read-only include mechanisms;
- all new files read by `reindex` are trust inputs and must be registered in manifest/state/path validation with edit/create/delete fail-closed tests;
- ontology output is advisory navigation metadata; trusted answers remain backed only by verified approved claims;
- viewer routes remain loopback, read-only, escaped, and scoped to launch-time workspaces.

## Validation strategy
- implement focused integration suites named in the plan proofs first, then full `cargo test --workspace`, clippy, fmt, audit, build, smoke, diff-check and release build before handoff;
- use isolated `ZBRAIN_HOME` and temp `XDG_CONFIG_HOME` for all tests/smoke; never mutate real `~/.zbrain`;
- independent verifier required by high-risk lane before final handoff.

## Log
- 2026-12-17T02:42:23Z — wave1-traversal — start — bootstrap v0.10 implementation from approved plan
- 2026-12-17T02:48:28Z — wave1-traversal — done — wave1 implemented at d9f36c6; ontology_traversal integration proof 4/4 pass; ontology_graph unit tests pass; clippy -D warnings and fmt check pass
- 2026-12-17T02:49:41Z — wave1-traversal — decision — hardened wave1 regression fixture: query subject seed now proven without relying on a direct claim hit; ontology_traversal proof 5/5 pass
- 2026-12-17T02:56:07Z — wave1-traversal — done — independent verifier PASS at b871a398d5c0a8c5682e3913ea06dface4f9b01e; 173/173 focused tests pass; stale/future direct hits cannot seed, global limit/depth ordering enforced, stale candidates do not consume budget, traversal maxima enforced
- 2026-12-17T02:59:35Z — wave2-coverage-directory — start — implement ONT-22 coverage diagnostics and ONT-23 subject directory
- 2026-12-17T02:59:35Z — wave2-coverage-directory — done — implemented at fc8ac23; ontology_coverage 2/2, ontology_cli 10/10, view_ontology_directory 3/3, view_trust 18/18, ontology_mcp 6/6, slim_graph 13/13, clippy/fmt/diff pass
- 2026-12-17T03:09:26Z — wave2-coverage-directory — done — independent verifier PASS at e357344422df847773a3d1e62346d6670bb020bc; coverage warnings no longer abort doctor or displace termination recovery; directory read-only and navigable; 195 verifier tests plus focused suites pass
- 2026-12-17T03:21:33Z — wave3-mcp-query — done — independent verifier PASS at d983b447c83738291c9dfbe42671f0bb1a50f4a6; punctuation aliases exact and collision-safe, never-indexed probes write nothing, positive numeric bounds enforced; 168/168 focused tests pass
- 2026-12-17T04:08:10Z — wave5-retrieval-comparison — done — independent verifier PASS at 5423a9583284d43ae0e69bf0b3099adf2d5fe67f; residual duplicate retrieval scoring and dynamic corpus-size findings resolved; 5/5 comparison tests, 5/5 eval units, 3/3 independent probes pass
- 2026-12-17T04:08:45Z — wave4-reader-review — done — independent verifier PASS at 22ff8766a4efc0c0f3e53587f6de677e721ac4fc; read-only viewer/MCP preserve lock metadata at 0600 and 0640; 57/57 focused tests pass with no file creation or SQLite sidecars
- 2026-12-17T05:16:09Z — wave6-recovery-gate — start — run recovery and compatibility gate at a78a2da
- 2026-12-17T05:16:10Z — wave6-recovery-gate — done — independent verifier PASS on Linux at a78a2dae72d60f6221dc2d63b6625598b828faef; recovery gate 7/7, transition 23/23, focused suites 115/115, workspace 835/835, smoke/clippy/fmt/diff pass; deletion matrix 58/58; 60 HTTP and 8 MCP read-only/scope checks pass

## Current State and Next Action
- lifecycle_status: in-progress
- blockers: none
- open_items: implement wave1-traversal.
- exact_next_action: work full phase wave1-traversal
