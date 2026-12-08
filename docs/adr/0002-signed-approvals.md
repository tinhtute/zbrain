# ADR 0002: Signed approvals

- Status: Accepted
- Date: 2026-11-12
- Deciders: owner (decided 2026-11-12, see Decision)
- Plan: `.monows/plans/completed/audit-hardening.md` item 3
- Audit: `docs/audit/2026-11-09/01-audit.md`, repros 01 (forged approved claim) and 02 (scripted approve)

## Problem

An approved claim is trusted when `verified.digest` equals a sha256 of the
rendered file (`claims.rs` `claim_verification_digest` / `verify_claim_digest`).
The digest has no key. Anyone who can write a file can compute it, so a
hand-written `status: approved` claim with a recomputed digest passes `reindex`
and `ask` (repro 01). `claim approve` now needs a TTY ceremony, but
`scripts/owner-approve.py` drives it over a pty, so the TTY gate stops pipes and
is not owner proof (CHANGELOG, `approval.rs`). Approval needs something the
writer of a file does not have: a signature by a key the owner controls.

## Threat model

| # | Actor / event | In scope |
|---|---|---|
| T1 | Agent with a shell and a pty, same uid as the owner | yes, but see "Limit of this decision" |
| T2 | Forged claim file, no key access (repro 01) | yes: must fail verification |
| T3 | Key rotation, key loss, key compromise | yes |
| T4 | CI and `make smoke` need scripted approval | yes, without weakening production |
| T5 | macOS and Linux (CI: ubuntu + macos) | yes |

Out of scope: root or kernel compromise, a malicious zbrain binary, physical
access.

## Decision

Owner decision, 2026-11-12:

1. **Key location: a key file outside `ZBRAIN_HOME` (formerly Option B), and it
   is the only backend.** Ed25519 over the existing digest. There is no keyring
   dependency and no signer-backend interface to maintain.
   - Private key: `$XDG_CONFIG_HOME/zbrain-keys/approval.ed25519`; public key
     `approval.pub` and key state `approval.keys.yaml` (active, retired,
     revoked) beside it. `XDG_CONFIG_HOME` falls back to `~/.config` when unset;
     the same path is used on macOS and Linux.
   - Modes: directory `0700`, every file `0600`.
   - Refuse, fail closed, when the key directory or file is a symlink, resolves
     inside `ZBRAIN_HOME`, or has looser modes than above.
   - The public key and key state live in the key directory, so the anchor has
     the private key's protection. `config.yml` gains no trust data, at most
     `signing: required` (a pin, not an anchor).
   - Dependencies: `ed25519-dalek` and `sha2`, plus `base64` (the on-disk
     encoding) and `getrandom` with its `rand_core` traits (key generation). No
     platform code.
2. **Migration: sign at key init through one batch owner ceremony** (amended
   2026-11-17, see "Amendment"). It lists id, title,
   `verified.at` and digest for every approved claim and lets the owner exclude
   any. Legacy claims stay unsigned and untrusted until re-signed; `doctor`
   prints the exact command. No in-file legacy marker, and no grandfather
   baseline. See "Migration of already-approved claims".
3. **Revoke and supersede signing is a follow-up item, not part of this
   change.** Until it landed, those transitions stayed forgeable (repro 04).
   The follow-up is "Amendment (2026-12-08): Termination head": an
   owner-signed termination head now stops a writer without the key from
   resurrecting a revoked or superseded claim. The transition body itself
   stays unsigned (NG5).

### Limit of this decision

An agent running as the owner's uid can read the owner's files, including the
key file, with `cat` and no prompt. This decision is not owner proof against T1.
It closes T2 only: a forged file now needs the private key, not just a hash.

What it still improves, even against T1:

1. T2 is closed.
2. The attack is no longer "write a file". It becomes "read the key file or
   replace the trust anchor", which is a distinct, auditable action.
3. Stronger steps stay possible later without another format change: a
   passphrase-encrypted key or a hardware key behind the same signature field.

The anchor problem is handled by placement: the public key must not sit under
`ZBRAIN_HOME`, or an agent could replace it and re-sign everything with its own
key. A same-uid agent can still `chmod` and replace the key directory; that is
the same T1 limit.

### How smoke and CI approve without weakening production

- `make smoke` and tests run with a temp `ZBRAIN_HOME` and a temp
  `XDG_CONFIG_HOME`, so the key directory resolves under the temp root. They
  generate a throwaway key there and approve with it. Their anchor is the
  throwaway public key, so a smoke-signed claim is invalid under the owner's
  real home and vice versa.
- Production never honors a key override that points inside the real
  `ZBRAIN_HOME`, and never falls back to an unsigned approval when the signer is
  missing: it fails closed.
- `scripts/owner-approve.py` keeps driving the pty ceremony; the ceremony then
  signs with the test key. The ceremony and the signature are separate gates:
  the TTY confirms presence, the key proves authorship.
- `XDG_CONFIG_HOME` is the only key-path input: there is no `ZBRAIN_KEY_DIR`
  override and no flag. An agent can set it, but it only selects a different
  trust root, not the owner's.

## Considered

### Option A: key in the OS keychain (not chosen)

macOS Keychain, Linux Secret Service (libsecret / gnome-keyring / KWallet), item
`zbrain` / `approval-key-<key_id>` holding the private key and a second item for
the public key and metadata.

Why not chosen:

- Its only edge over the key file is against T1, and only on macOS, through
  per-binary access prompts. That behavior was never tested here (Sources S3).
- On Linux, Secret Service has no per-application gate once the collection is
  unlocked (S4, unverified), so it is no stronger than the key file there.
- It costs the `keyring` crate plus platform backends, D-Bus on Linux, no
  Secret Service on default Linux CI runners, and possible re-prompts when the
  macOS binary identity changes on rebuild.
- The owner chose one simple backend over a second whose value is unproven.

If a prompt-per-use or hardware-backed key is wanted later, it can sit behind
the same `sig` field without a format change.

### Comparison (as evaluated)

| Criterion | A: keychain (not chosen) | B: key file outside ZBRAIN_HOME (chosen) |
|---|---|---|
| T1 same-uid agent reads key | macOS: prompt for a non-trusted binary (untested); Linux: no gate once unlocked | always, silently |
| T2 forged claim (repro 01) | fails | fails |
| Forged claim plus replaced anchor | macOS: modifying another app's item prompts (untested); Linux: allowed | allowed (same uid can chmod and replace) |
| Rotation | new item, old public key kept as retired | same |
| Loss | keychain reset or reinstall loses it; no export by default | file backup is the owner's job |
| CI and `make smoke` | Linux CI has no Secret Service by default; needs a test backend | works anywhere with a temp dir |
| macOS rebuilds | binary identity changes; ad-hoc builds may re-prompt (untested) | none |
| Dependencies | `keyring` plus platform backends, D-Bus on Linux | `ed25519-dalek` plus `sha2` |
| Value against T1 | real on macOS, equal to B on Linux | minimal: stops T2 and accidental writes only |

## On-disk format changes (described, not made)

Claim `verified` block gains fields. Existing fields stay.

```yaml
verified:
  at: 2026-11-12T10:00:00Z
  by: owner
  digest: sha256:...          # unchanged: claim_verification_digest
  alg: ed25519                # new
  key_id: a1b2c3d4e5f60718    # new: first 16 hex of sha256(public key)
  sig: base64...              # new
```

- Signed message (v2, see "Amendment"): `"zbrain.approval/v2\n" + workspace +
  "\n" + claim_id + "\n" + verified.digest + "\n" + verified.at + "\n" +
  verified.by + "\n" + key_id`. The pre-release v1 message had no workspace
  line. The digest blanks
  `at`/`by` (`claim_verification_digest`), so signing only the digest would leave
  them forgeable; the signature must bind them.
- Verification: recompute the digest, check `key_id` is in the anchor and not
  revoked-before-`at`, check the signature. Runs on every read path (item 4
  builds the shared path in `claims.rs`): `reindex`, `ask`, `ask --as-of`,
  viewer, MCP resources, `status`.
- `render_claim_markdown` (claims.rs ~811-820) emits the three new keys; parse
  (claims.rs ~474, ~500) accepts them. A claim with `verified.digest` but no
  `sig` is `unsigned` and untrusted after the migration cutover.
- Anchor: `approval.pub` plus `approval.keys.yaml` in the key directory, mode
  `0600`.
- Revoke and supersede are not signed in this change (Decision 3). The
  termination head amendment protects them without signing the transition
  body.

## Migration of already-approved claims

Decided: re-sign through one batch owner ceremony (the batch action digest
exists in `approval.rs`).

- The ceremony prints id, title, `verified.at` and digest for each approved
  claim, and lets the owner exclude any. It signs the current canonical content
  of the rest.
- Excluded and not-yet-re-signed legacy claims stay unsigned: not trusted.
  `doctor` lists them with the exact command.
- Residual risk: trust on first use. A claim forged before migration gets signed
  if the owner does not review the list.
- Rejected alternatives: an in-file marker (`verified.legacy: true`) is worthless
  because a forger writes it (repro 01 again); failing closed with no re-sign
  path breaks every existing workspace.

## Amendment (2026-11-17, security review before v0.5.0)

A review of the release candidate found three ways a writer of files (T2)
still got an owner signature. All three are fixed in the same release.

1. **Grants are signed.** The challenge file recorded `granted` and the token
   hash in plain JSON, so a writer could grant a challenge and choose the token;
   `apply` then signed the claim. `grant` now signs the record with the owner
   key (`"zbrain.grant/v1"` over id, workspace, operation, action digest, token
   hash, token expiry, grant time, granted and skipped items, key id), and
   `apply` verifies it before it compares the token. Only the active key
   verifies a grant. Every lifecycle `apply`, revoke included, now needs the
   key.
2. **The signature binds the workspace** (`zbrain.approval/v2`). A v1-signed
   claim copied into another workspace verified there.
3. **Legacy claims are signed only at key init.** The original migration let
   `claim resign` sign any approved claim with a valid digest at any time. A
   writer could strip the signature off a signed claim, rewrite it with a
   recomputed digest, and wait for the owner to re-sign it; the ceremony list
   was the only control. Now:
   - `key init` builds the key in memory, runs the batch ceremony per
     workspace, signs the confirmed claims, and writes the key and anchor
     last. A refused or interrupted run commits no key, so the rerun starts
     over. The premise is that, before a key exists, every approved claim is
     legacy: there is nothing to strip.
   - After key init, an approved claim without a valid signature has no
     signing path. `doctor` names it and the owner supersedes or revokes it
     (those transitions read the claim without requiring trust).
   - `claim resign` only upgrades a claim with a valid v1 signature to v2. It
     refuses a v1 claim whose id also exists in another workspace, because v1
     does not say which workspace it was signed for.
   - Residual risk: `migrate okf` run after key init produces unsigned
     approved claims that can only be superseded. Run it before key init.

## Amendment (2026-12-08): Termination head

Plan: `.monows/plans/completed/termination-head.md`. This amendment carries out
Decision 3's follow-up for revoke and supersede. It does not sign the
transition body (NG5). Instead, every termination goes into a set, and a
termination head signed with the owner key covers that set.

### Problem

Transitions carry no signature, so a writer of files (T2) could bring a
terminated claim back into trusted results:

- F1: move the terminal transition's `at` into the future, so `ask --as-of`
  served the claim as `ready`.
- F2: delete the terminal transition and set `status: approved`, so `ask`
  served the claim again.

Tests `f1_*` and `f2_*` in `crates/zbrain/tests/termination_head.rs` cover
both, including the combined attacks where the set and the index are edited
too.

### Files

- **Termination set:** `{workspace}/lifecycle/terminations.jsonl` (file
  `0600`, dir `0700`), append-only. Each line is one canonical JSON object
  `{workspace, id, digest, kind, at, by}` ending in `\n`; `kind` is `revoked`
  or `superseded`. The set is a trust input: the manifest kind
  `terminations`, its `index_state.rs` validator arm and `is_trust_input_path`
  cover it, so editing, creating or deleting it makes `ask` fail closed.
- **Termination head:** `{key_dir}/heads/{runtime_hash}/{workspace}.yaml`
  (file `0600`, dirs `0700`), in the key directory and so outside
  `ZBRAIN_HOME`. Fields: `schema: zbrain.termination-head/v1`, `workspace`,
  `counter` (the set's line count), `set_digest` (sha256 of the set bytes),
  `signed_at`, `key_id`, `sig`. The signed message is
  `"zbrain.termination/v1\n" + workspace + "\n" + counter + "\n" +
  set_digest + "\n" + signed_at + "\n" + key_id`. `runtime_hash` is the
  sha256 of the realpath of `runtime_dir`, so a symlinked `ZBRAIN_HOME` finds
  the same head and another runtime never shares it.
- **Intent file:** `{workspace}.pending` beside the head. It holds the sha256
  of the one line about to be appended, then that line.

The index (schema 6) records the counter and digest of the live termination
head. The head is not a manifest entry, so editing, deleting or creating it
also makes `ask` fail closed (`trust_input_head_*`), and so does creating an
intent file (`trust_input_intent_create_fails_closed`).

### Recording a termination

`claim revoke` and the approval of a draft that supersedes (CLI `claim
approve` and MCP `claim_lifecycle apply`) record the termination inside
their commit. The write order is intent → set line (fsynced) → head → remove
the intent → canonical claim and journal.

- The owner key is required. A missing or loose key fails closed with every
  file unchanged (`lifecycle_revoke_without_key_fails_closed`).
- Each terminated claim gets its own intent → line → head cycle, including
  each entry of a multi-supersede (`intent_multi_supersede_crash`).
- Terminations are keyed by claim id. An id already in the set, at any
  digest, leaves the set and head unchanged, and the canonical write still
  completes (`lifecycle_duplicate_is_noop`,
  `lifecycle_duplicate_id_other_digest_is_noop`,
  `head_crash_after_head_rerun_completes`). The entry's `digest` is
  informational.
- A workspace with no termination head refuses a terminating commit until it
  is seeded. A plain approve with no supersede is still allowed
  (`lifecycle_terminating_commit_refuses_unseeded`,
  `lifecycle_plain_approve_allowed_unseeded`).
- Batch apply cannot terminate a claim: preparing a batch refuses a draft
  that supersedes (`lifecycle_batch_apply_appends`).

### Crash recovery

While an intent file exists, trusted reads fail closed. Only the next
lifecycle command, under the workspace lock, resolves it, and it reads only
the intent file:

- the set is exactly what the head signs: drop the intent
  (`intent_without_line_discarded`);
- the set is the signed bytes plus a torn tail that is a byte prefix of the
  intended line: truncate the tail, then drop the intent
  (`intent_torn_line_truncated`);
- the set is the signed bytes plus exactly the intended line: sign a head
  over it, then drop the intent (`intent_matching_line_accepted`);
- anything else fails closed, leaves every file untouched, and `doctor`
  names it.

A writer without access to the key dir cannot write the intent file, so
recovery needs no TTY. After a crash and a re-run, the set entry keeps the
first run's `at` (`head_crash_after_head_rerun_completes`); the set entry is
the clock that `--as-of` uses.

### Reading

`reindex` and every read path check the set against the live
termination head: `ask`, `ask --as-of`, `status`, the viewer, MCP, each
`--include` workspace against its own head, and support and conflict
closure.

- An `approved` claim whose id is in the set is never trusted, at any digest.
  `reindex` rejects it without rewriting canonical files.
- A set or head that does not match fails closed, and `doctor` names it.
- Under `--as-of`, a terminated claim's window ends at the earliest set entry
  for its id, never at the canonical transition's `at`. A terminated claim
  with no set entry is not trusted, so the answer is `gap`.
- A workspace with no head, no set and no intent is unseeded, and `doctor`
  names it. Its live reads (`ask`, `status`, the viewer, MCP) keep the
  legacy behaviour, so they cannot block an F2 resurrection (NG6). `--as-of`
  is stricter: with no set entries, it answers `gap` for every revoked or
  superseded claim until the workspace is seeded. A set with no head fails
  closed.

Tests: `reindex_*`, `read_*`, `head_live_*` and `trust_input_*` in
`termination_head.rs`.

`doctor` names each head finding and exits `2`: not seeded, a set without
a head, a head without a set, a set digest mismatch, a bad signature, a key
that refuses the head's `signed_at`, a pending intent, and invalid files or
modes (`HeadFinding` in `termination.rs`). `doctor_names_*` in
`termination_lifecycle.rs` covers each finding except the refused key and
invalid files. For an approved claim that the
verified set already terminates, `doctor` prints the revoke command that
finishes it (`doctor_prints_revoke_for_terminated_approved`).

### New workspaces

`workspace create` makes the directory first and signs an empty head last
when the owner key exists. A re-run that finds a verified empty head accepts
it, and a non-empty head for that name is refused (`head_create_*`). Without
a key there is no head, and the workspace stays unseeded until the seed
ceremony runs.

### Seed ceremony

Existing workspaces are seeded through a TTY ceremony:

- `zbrain upgrade` seeds the resolved workspace, after the v1 → v2 re-sign,
  once the owner key exists.
- `zbrain key init` seeds every workspace after the key commits. It opens
  the prompt before writing anything, so it needs a TTY whenever a workspace
  exists, even with no approved claims
  (`key_init_without_approved_claims_prompts_only_the_seed`). It stops at
  the first workspace whose seed fails: the key stays committed, the error
  names `zbrain upgrade --workspace <name>`, and every workspace after it
  stays unseeded until `upgrade` seeds it (`doctor` names each one).

The seed holds:

- every revoked or superseded claim, at its last terminal transition's
  `at` (a legacy row with no terminal transition uses its `verified.at`);
- every claim named in the `supersedes` of a successor that verifies as it
  stood when approved (approved, or terminated with a terminal transition
  that binds its approved digest), at the successor's `verified.at`
  (`seed_includes_signed_supersedes`, `seed_follows_a_supersede_chain_*`,
  `seed_bounds_*`).

Each id keeps its earliest `at`. An `at` later than the seed time is clamped
to the seed time (`seed_clamps_future_at`).

The ceremony prints to stderr one line per entry, `terminated <id> <kind> at
<at> by "<by>"` (with `(clamped from <at>)` for a clamped entry), then the
entry count and the set digest. The owner types the last 16 hex characters
of the set digest, even when the set is empty. Writer-controlled text is
escaped: control, bidi and invisible characters, backslashes and quotes.
Whitespace runs collapse to one space (`seed_ceremony_*`).

- A head that verifies is skipped with no prompt, so a second `upgrade` is
  a no-op (`seed_skips_verified_head`). A head that does not verify is
  refused, never seeded over (`seed_refuses_reseed_on_mismatch`).
- A wrong suffix writes nothing, and the rerun starts over
  (`seed_wrong_suffix_writes_nothing_and_reruns`).
- The seed refuses:
  - invalid claim files (`seed_refuses_an_invalid_claim_file`);
  - a signed successor that names a missing or draft predecessor
    (`seed_refuses_a_missing_superseded_predecessor`,
    `seed_refuses_a_superseded_predecessor_hidden_as_draft`). The way out
    is to restore the predecessor from git history;
  - a successor that carries signature fields that verify neither as v2 nor
    as v1 (`seed_refuses_a_successor_whose_signature_no_longer_verifies`,
    `seed_refuses_a_tampered_signed_chain_link`).
- A seed marks the index dirty (`cli.rs`, after a seed is written), so run
  `zbrain reindex` after it. Seeding unlocks revoke and supersede and clears
  the `doctor` finding (`seed_unlocks_revoke_and_clears_doctor`).

### Rotation

`zbrain key init --recover` handles the termination head:

1. Before anything is written, it verifies every head of this runtime and
   its set under the previous anchor, so a head signed with the retired key
   still checks. Any failure refuses the whole recovery with nothing written
   (`rotate_verifies_before_resign`, `rotate_refuses_revoked_key_head`).
2. After the new key commits, it re-signs each head under the new key and
   keeps the counter and set digest.
3. If a re-sign fails after the commit, the head stays signed by the retired
   key and still verifies. The next revoke or supersede signs a new head with
   the new key (`recover_resign_failure_leaves_a_valid_head`,
   `rotate_then_revoke_appends`).

### Accepted limits

- NG1: rolling back the key dir itself is not detected. The key dir is the
  trust root.
- NG2 (F3): a forged revoke that suppresses a claim is accepted. It is
  equivalent to deleting the claim file.
- NG3: seeding blocks the resurrection of legacy terminated rows but does
  not re-sign them, so `ask --as-of` still answers `gap` for them: the
  as-of path requires a valid approval signature (`verify_claim_trust_at`).
- NG4: the head is not synced across devices.
- NG5: the transition body is not signed.
- NG6: in a workspace that has not been seeded yet, reads cannot block an F2
  resurrection (trust on first use). `doctor` names the workspace.
- NG7: during development, phases 1–2 locked terminating commits in legacy
  workspaces until the seed landed. The combined attacks (claim, set and
  index edited together; on paths that skip the index, a restored claim with
  the set emptied or deleted) are closed only from phase 2 on.
- NG8: re-creating a workspace whose head is non-empty fails closed, and so
  does a head signed by a revoked key; no CLI command marks a key revoked.
  Recovery from either is manual.
- The seed trusts what is on disk when it runs. It cannot see a successor
  hidden before seeding, or a chain link whose signature block was stripped
  entirely (an unsigned successor names nothing). Seed from a clean checkout
  verified against git, and review the listed entries before you confirm.
- A pending intent with a lost private key deadlocks the workspace:
  `key init --recover` refuses while an intent is pending
  (`check_heads_for_rotation`). To recover, restore the private key from
  backup. An owner-signed termination reset command is a backlog follow-up
  outside this plan.
- A set file with no head is replaced by the seed, not folded in
  (`termination::seed`).

## Key rotation and loss

- Rotation of a working key: no command ships. `key init` refuses when a key
  already exists, and `key init --recover` refuses while the anchor still
  records the private key on disk. The original design, a `key rotate`
  command that signs a key-state record with the old key, was not built.
- Compromise: the key state can mark a key `revoked`, but no CLI command
  sets it (NG8). A claim or termination head signed by a revoked key does not
  verify.
- Loss: `zbrain key init --recover` generates a new key and prints its key
  id. It writes the key only when the owner types that id. Previous keys are
  marked retired, so claims they signed before retirement keep verifying,
  and new approvals use the new key. It verifies every termination head
  before the new key commits and re-signs them after (see "Rotation" in the
  termination head amendment). This is trust on first use again, so the ceremony makes the
  owner type the new key id.

## Open questions

- Should the key be passphrase-protected, accepting a prompt on every approval?
  Not decided here; the signature field allows it later.
- Ordering with item 4: verification lands first and is a no-op for `sig` until
  this ADR's implementation ships.

## Sources

External claims; this session did not open the doc pages, so S3 and S4 are
unverified recollection of the platform documentation.

- S1: crates.io API, fetched 2026-11-12: `keyring` 4.2.0 (updated 2026-08-29,
  ~39.3M downloads, repo open-source-cooperative/keyring-rs); `ed25519-dalek`
  3.0.0 (updated 2026-07-06, ~272M downloads, dalek-cryptography);
  `security-framework` 3.7.0 (updated 2026-02-20, ~447M downloads);
  `secret-service` 5.2.0 (updated 2026-11-06, ~27.6M downloads); `zeroize` 1.9.1
  (updated 2026-10-06). Version numbers and dates are from the API; API shapes
  and backend feature flags of these versions were not read.
- S2: repository evidence: `crates/zbrain/src/claims.rs` (verification digest,
  render/parse of `verified`), `crates/zbrain/src/approval.rs` (challenge,
  batch action digest, TTY ceremony), `scripts/owner-approve.py` (pty driver),
  `CHANGELOG.md` (TTY is friction), `docs/audit/2026-11-09/repro/01_forge_approved.sh`,
  `02_scripted_approve.sh`.
- S3 (unverified): Apple, "Keychain Services" and "Access Control Lists for
  keychain items" (developer.apple.com/documentation/security/keychain_services):
  an item has a trusted-application list; other applications cause an
  authorization prompt. Behavior for the `security` CLI and for ad-hoc signed
  binaries is untested.
- S4 (unverified): freedesktop.org Secret Service API specification
  (specifications.freedesktop.org/secret-service/latest): clients reach
  collections over the session bus; unlocking is per collection, and the spec
  defines no per-application ACL.
