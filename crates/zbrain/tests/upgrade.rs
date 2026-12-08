//! `zbrain upgrade` replaces `migrate okf` and `claim resign` (plan R7).
//!
//! It runs the OKF migration, then the v1 -> v2 re-sign TTY batch, then lists
//! every approved claim that still has no valid owner signature with the
//! commands that retire it. It never signs a legacy claim: ADR 0002 keeps that
//! to `key init`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chrono::{TimeZone, Utc};
use ed25519_dalek::Signer;
use serde_json::Value;
use zbrain::approval::{
    action_digest_suffix, compute_challenge_action_digest, ChallengeItem, ChallengePrepare,
};
use zbrain::assets::extract_bundled_assets;
use zbrain::claims::{
    claim_verification_digest, parse_claim_markdown, render_claim_markdown, Claim, ClaimStore,
    ClaimTransition, CLAIM_BASIS_OWNER, CLAIM_STATUS_APPROVED, CLAIM_TRANSITION_APPROVE,
    OKF_CLAIM_TYPE,
};
use zbrain::cli::{new_app, App, CliError, PromptSource};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::index::IndexStore;
use zbrain::paths::{Options, Paths};
use zbrain::signing::{approval_message_v1, KeyStore, APPROVAL_ALGORITHM};
use zbrain::workspace::create_workspace;

const WS: &str = "research";

struct Fixture {
    dir: PathBuf,
    paths: Paths,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(name: &str) -> Fixture {
    fixture_with(name, false)
}

/// The owner key exists before the workspace, so `create_workspace` signs
/// its empty termination head and revoke/supersede can run.
fn keyed_fixture(name: &str) -> Fixture {
    fixture_with(name, true)
}

fn fixture_with(name: &str, key_first: bool) -> Fixture {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "zbrain-upgrade-{}-{}-{name}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut paths = Paths::resolve(Options {
        cwd: Some(dir.join("project")),
        home_dir: Some(dir.clone()),
        runtime_dir: Some(dir.join(".zbrain")),
    })
    .unwrap();
    // The owner key lives outside the runtime root, under a temp XDG dir.
    paths.key_dir = dir.join("xdg/zbrain-keys");
    ensure_config(&paths.config_file).unwrap();
    extract_bundled_assets(&paths).unwrap();
    if key_first {
        zbrain::signing::KeyStore::init(&paths, Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap())
            .unwrap();
    }
    create_workspace(
        &paths,
        WS,
        &FixedClock::new(Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap()),
    )
    .unwrap();
    Fixture { dir, paths }
}

#[derive(Clone, Default)]
struct SharedOut(Rc<RefCell<Vec<u8>>>);

impl Write for SharedOut {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Cli {
    app: App,
    out: SharedOut,
    err: SharedOut,
}

impl Cli {
    fn new(paths: Paths) -> Self {
        let out = SharedOut::default();
        let err = SharedOut::default();
        let mut app = new_app(paths);
        app.stdout = Box::new(out.clone());
        app.stderr = Box::new(err.clone());
        app.stdin = Box::new(Cursor::new(Vec::new()));
        app.prompt = PromptSource::Scripted(Vec::new());
        app.clock = std::sync::Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap(),
        ));
        Self { app, out, err }
    }

    fn run(&mut self, list: &[&str]) -> Result<(), CliError> {
        self.out.0.borrow_mut().clear();
        self.err.0.borrow_mut().clear();
        let argv: Vec<String> = list.iter().map(|value| value.to_string()).collect();
        self.app.run(&argv)
    }

    fn run_ok(&mut self, list: &[&str]) -> String {
        self.run(list).unwrap_or_else(|err| {
            panic!(
                "run({list:?}) error = {err}; stderr = {}",
                String::from_utf8_lossy(&self.err.0.borrow())
            )
        });
        self.stdout()
    }

    /// Runs `list` as an owner who confirms every ceremony prompt with the
    /// digest it was just shown on stderr.
    fn run_owner(&mut self, list: &[&str]) -> String {
        let err = self.err.clone();
        self.app.prompt = PromptSource::Live(Box::new(move || shown_digest_suffix(&err)));
        self.run_ok(list)
    }

    fn stdout(&self) -> String {
        String::from_utf8(self.out.0.borrow().clone()).unwrap()
    }

    /// `upgrade` with no scripted confirmation: any prompt fails the run.
    fn upgrade_no_prompt(&mut self) -> Value {
        self.app.prompt = PromptSource::Scripted(Vec::new());
        serde_json::from_str(&self.run_ok(&["upgrade"])).unwrap()
    }

    /// `upgrade` answering the re-sign batch with `answer`.
    fn upgrade_answering(&mut self, answer: String) -> Result<Value, CliError> {
        self.app.prompt = PromptSource::Scripted(vec![answer]);
        self.run(&["upgrade"])?;
        Ok(serde_json::from_str(&self.stdout()).unwrap())
    }
}

/// The last 16 hex characters of the last digest a ceremony printed.
fn shown_digest_suffix(err: &SharedOut) -> String {
    let text = String::from_utf8(err.0.borrow().clone()).unwrap();
    let digest = text
        .lines()
        .filter_map(|line| line.split_once("digest: ").map(|(_, rest)| rest.trim()))
        .rfind(|digest| !digest.is_empty())
        .unwrap_or_else(|| panic!("no digest shown: {text}"))
        .to_string();
    digest[digest.len() - 16..].to_string()
}

fn claim_path(fx: &Fixture, id: &str) -> PathBuf {
    fx.paths
        .workspaces_dir
        .join(WS)
        .join("wiki/projects")
        .join(format!("{id}.md"))
}

fn approved_claim(id: &str, title: &str, body: &str) -> Claim {
    let mut claim = Claim {
        claim_type: OKF_CLAIM_TYPE.into(),
        id: id.into(),
        tier: "projects".into(),
        status: CLAIM_STATUS_APPROVED.into(),
        title: title.into(),
        basis: CLAIM_BASIS_OWNER.into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        created_by: "owner".into(),
        verified_at: "2026-01-01T00:00:00Z".into(),
        verified_by: "owner".into(),
        transitions: vec![ClaimTransition {
            kind: CLAIM_TRANSITION_APPROVE.into(),
            at: "2026-01-01T00:00:00Z".into(),
            by: "owner".into(),
            ..ClaimTransition::default()
        }],
        body: body.into(),
        ..Claim::default()
    };
    claim.verified_digest = claim_verification_digest(&claim).unwrap();
    claim
}

/// An approved OKF claim with a valid digest and no owner signature: what a
/// pre-key release wrote, or a writer who never saw the key.
fn write_unsigned_claim(fx: &Fixture, id: &str, title: &str, body: &str) {
    let claim = approved_claim(id, title, body);
    std::fs::create_dir_all(claim_path(fx, id).parent().unwrap()).unwrap();
    std::fs::write(claim_path(fx, id), render_claim_markdown(&claim).unwrap()).unwrap();
}

/// A claim signed by the active key under the v1 message (no workspace
/// binding): what a v0.4 `claim approve` wrote.
fn write_v1_signed_claim(fx: &Fixture, id: &str, title: &str, body: &str) {
    write_unsigned_claim(fx, id, title, body);
    let path = claim_path(fx, id);
    let mut claim = parse_claim_markdown(
        "projects",
        &format!("projects/{id}.md"),
        &std::fs::read(&path).unwrap(),
    )
    .unwrap();
    let (key_id, key) = KeyStore::open(&fx.paths)
        .unwrap()
        .active_signing_key()
        .unwrap();
    let signature = key.sign(&approval_message_v1(&claim, &key_id));
    claim.verified_alg = APPROVAL_ALGORITHM.to_string();
    claim.verified_key_id = key_id;
    claim.verified_sig = BASE64.encode(signature.to_bytes());
    std::fs::write(&path, render_claim_markdown(&claim).unwrap()).unwrap();
}

/// A pre-OKF claim file (`schema: zbrain.claim/v1`) that `migrate okf` used
/// to convert.
fn write_okf_legacy_draft(fx: &Fixture, id: &str) {
    let legacy = format!(
        "---\nschema: zbrain.claim/v1\nid: {id}\nstatus: draft\ntitle: Legacy Claim\nbasis: owner\ncreated_at: 2026-07-30T09:00:00Z\ncreated_by: owner\ntags: [legacy]\n---\n\nLegacy body\n"
    );
    std::fs::create_dir_all(claim_path(fx, id).parent().unwrap()).unwrap();
    std::fs::write(claim_path(fx, id), legacy).unwrap();
}

/// The suffix the owner types for the re-sign batch over the v1 candidates.
fn resign_suffix(fx: &Fixture) -> String {
    let candidates = ClaimStore::new(fx.paths.clone())
        .resign_candidates(WS)
        .unwrap();
    assert!(!candidates.is_empty(), "no v1 claim to re-sign");
    let items = candidates
        .iter()
        .map(|candidate| ChallengeItem {
            claim_id: candidate.id.clone(),
            canonical_draft_digest: candidate.digest.clone(),
        })
        .collect();
    let digest = compute_challenge_action_digest(&ChallengePrepare {
        workspace: WS.to_string(),
        operation: "resign".to_string(),
        items,
        ..ChallengePrepare::default()
    });
    action_digest_suffix(&digest).to_string()
}

fn wiki_snapshot(fx: &Fixture) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(&fx.paths.workspaces_dir.join(WS).join("wiki"), &mut out);
    out
}

fn unsigned_ids(report: &Value) -> Vec<String> {
    report["unsigned"]
        .as_array()
        .unwrap_or_else(|| panic!("no unsigned list: {report}"))
        .iter()
        .map(|entry| entry["id"].as_str().unwrap().to_string())
        .collect()
}

fn approved_count(fx: &Fixture) -> i64 {
    IndexStore::new(fx.paths.clone())
        .rebuild(WS)
        .unwrap()
        .approved
}

#[test]
fn help_lists_upgrade_and_not_the_replaced_commands() {
    let fx = fixture("help");
    let mut cli = Cli::new(fx.paths.clone());
    let help = cli.run_ok(&["--help"]);
    assert!(help.contains("upgrade [--workspace <name>]"), "{help}");
    assert!(!help.contains("migrate okf"), "{help}");
    assert!(!help.contains("claim resign"), "{help}");
}

#[test]
fn upgrade_migrates_an_okf_legacy_workspace_before_key_init() {
    let fx = fixture("okf");
    let id = "clm_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    write_okf_legacy_draft(&fx, id);
    let mut cli = Cli::new(fx.paths.clone());

    // No owner key yet: migration still runs and nothing prompts.
    let report = cli.upgrade_no_prompt();
    assert_eq!(report["migration"]["migrated"], 1, "{report}");
    let contents = std::fs::read_to_string(claim_path(&fx, id)).unwrap();
    assert!(!contents.contains("schema: zbrain.claim/v1"), "{contents}");
    assert!(contents.contains("type: zbrain.claim"), "{contents}");
    assert!(
        contents.contains("profile: zbrain.trusted-memory/v1"),
        "{contents}"
    );
}

#[test]
fn upgrade_resigns_a_v1_claim_through_the_tty_batch() {
    let fx = fixture("v1");
    let id = "clm_0000000000000000000000000000001a";
    let mut cli = Cli::new(fx.paths.clone());
    cli.run_owner(&["key", "init"]);
    write_v1_signed_claim(&fx, id, "V1 claim", "v1 signed body\n");
    assert_eq!(approved_count(&fx), 0, "v1 must not verify as v2");

    let suffix = resign_suffix(&fx);
    let report = cli.upgrade_answering(suffix).unwrap();
    assert_eq!(
        report["resign"]["signed"],
        serde_json::json!([id]),
        "{report}"
    );
    assert!(unsigned_ids(&report).is_empty(), "{report}");
    assert_eq!(approved_count(&fx), 1);
}

#[test]
fn upgrade_with_a_wrong_suffix_signs_nothing_and_reruns() {
    let fx = fixture("v1-abort");
    let legacy = "clm_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let id = "clm_0000000000000000000000000000001b";
    let mut cli = Cli::new(fx.paths.clone());
    cli.run_owner(&["key", "init"]);
    write_okf_legacy_draft(&fx, legacy);
    write_v1_signed_claim(&fx, id, "V1 claim", "v1 signed body\n");
    let v1_bytes = std::fs::read(claim_path(&fx, id)).unwrap();

    let err = cli
        .upgrade_answering("0000000000000000".to_string())
        .unwrap_err();
    assert!(err.to_string().contains("digest suffix mismatch"), "{err}");
    // The migration step landed; the re-sign step wrote nothing.
    let migrated = std::fs::read_to_string(claim_path(&fx, legacy)).unwrap();
    assert!(migrated.contains("type: zbrain.claim"), "{migrated}");
    assert_eq!(std::fs::read(claim_path(&fx, id)).unwrap(), v1_bytes);

    let suffix = resign_suffix(&fx);
    let report = cli.upgrade_answering(suffix).unwrap();
    assert_eq!(report["migration"]["migrated"], 0, "{report}");
    assert_eq!(
        report["resign"]["signed"],
        serde_json::json!([id]),
        "{report}"
    );
}

#[test]
fn upgrade_never_signs_a_garbage_signature_claim_and_lists_it() {
    let fx = fixture("garbage-sig");
    let id = "clm_00000000000000000000000000000009";
    let mut cli = Cli::new(fx.paths.clone());
    cli.run_owner(&["key", "init"]);
    write_unsigned_claim(
        &fx,
        id,
        "Forged fact",
        "carries a signature that verifies under nothing\n",
    );
    let path = claim_path(&fx, id);
    let mut claim = parse_claim_markdown(
        "projects",
        &format!("projects/{id}.md"),
        &std::fs::read(&path).unwrap(),
    )
    .unwrap();
    let (key_id, _) = KeyStore::open(&fx.paths)
        .unwrap()
        .active_signing_key()
        .unwrap();
    claim.verified_alg = APPROVAL_ALGORITHM.to_string();
    claim.verified_key_id = key_id;
    claim.verified_sig = BASE64.encode([7u8; 64]);
    std::fs::write(&path, render_claim_markdown(&claim).unwrap()).unwrap();
    let before = std::fs::read(&path).unwrap();

    // A signature that verifies under neither v1 nor v2 is not a re-sign
    // candidate, so no prompt: an empty script must suffice.
    let report = cli.upgrade_no_prompt();
    assert_eq!(std::fs::read(&path).unwrap(), before, "{report}");
    assert_eq!(
        approved_count(&fx),
        0,
        "a forged signature must stay untrusted"
    );
    assert_eq!(unsigned_ids(&report), vec![id.to_string()], "{report}");
}

#[test]
fn upgrade_never_signs_an_unsigned_approved_claim_and_lists_it() {
    let fx = fixture("unsigned");
    let id = "clm_00000000000000000000000000000002";
    let mut cli = Cli::new(fx.paths.clone());
    cli.run_owner(&["key", "init"]);
    write_unsigned_claim(&fx, id, "Unsigned fact", "written after key init\n");
    let before = std::fs::read(claim_path(&fx, id)).unwrap();

    // No candidate to re-sign, so no prompt: an empty script must suffice.
    let report = cli.upgrade_no_prompt();
    assert_eq!(std::fs::read(claim_path(&fx, id)).unwrap(), before);
    let contents = String::from_utf8(before).unwrap();
    assert!(!contents.contains("sig: "), "{contents}");
    assert_eq!(
        approved_count(&fx),
        0,
        "an unsigned claim must stay untrusted"
    );

    assert_eq!(unsigned_ids(&report), vec![id.to_string()], "{report}");
    let entry = &report["unsigned"][0];
    let supersede = entry["supersede"].as_str().unwrap();
    let revoke = entry["revoke"].as_str().unwrap();
    assert!(
        supersede.starts_with(&format!("zbrain claim supersede {id} ")),
        "{supersede}"
    );
    assert!(supersede.contains("--workspace research"), "{supersede}");
    assert!(
        revoke.starts_with(&format!("zbrain claim revoke {id} ")),
        "{revoke}"
    );
    assert!(revoke.contains("--reason"), "{revoke}");
    assert!(revoke.contains("--workspace research"), "{revoke}");
}

#[test]
fn second_upgrade_run_is_a_no_op() {
    let fx = fixture("rerun");
    let legacy = "clm_cccccccccccccccccccccccccccccccc";
    let v1 = "clm_0000000000000000000000000000001c";
    let unsigned = "clm_00000000000000000000000000000003";
    let mut cli = Cli::new(fx.paths.clone());
    cli.run_owner(&["key", "init"]);
    write_okf_legacy_draft(&fx, legacy);
    write_v1_signed_claim(&fx, v1, "V1 claim", "v1 body\n");
    write_unsigned_claim(&fx, unsigned, "Unsigned fact", "unsigned body\n");

    let suffix = resign_suffix(&fx);
    let first = cli.upgrade_answering(suffix).unwrap();
    assert_eq!(first["migration"]["migrated"], 1, "{first}");
    assert_eq!(
        first["resign"]["signed"],
        serde_json::json!([v1]),
        "{first}"
    );
    assert_eq!(unsigned_ids(&first), vec![unsigned.to_string()], "{first}");
    let snapshot = wiki_snapshot(&fx);

    // Nothing left to migrate or re-sign: no prompt, no canonical write.
    let second = cli.upgrade_no_prompt();
    assert_eq!(second["migration"]["migrated"], 0, "{second}");
    assert_eq!(
        second["resign"]["signed"],
        serde_json::json!([]),
        "{second}"
    );
    assert_eq!(
        unsigned_ids(&second),
        vec![unsigned.to_string()],
        "{second}"
    );
    assert_eq!(wiki_snapshot(&fx), snapshot);
}

/// Split a listed command the way a POSIX shell would, dropping `zbrain`.
fn shell_argv(command: &str) -> Vec<String> {
    let rest = command
        .strip_prefix("zbrain ")
        .unwrap_or_else(|| panic!("not a zbrain command: {command}"));
    let out = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("printf '%s\\0' {rest}"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{command}");
    String::from_utf8(out.stdout)
        .unwrap()
        .split_terminator('\0')
        .map(str::to_string)
        .collect()
}

fn add_evidence(fx: &Fixture, cli: &mut Cli) -> String {
    let source = fx.dir.join("source.txt");
    std::fs::write(&source, "evidence bytes\n").unwrap();
    let source = source.to_str().unwrap().to_string();
    let out = cli.run_ok(&[
        "evidence",
        "add",
        "--file",
        &source,
        "--origin",
        &source,
        "--media-type",
        "text/plain",
    ]);
    let out: Value = serde_json::from_str(&out).unwrap();
    out["id"].as_str().unwrap().to_string()
}

#[test]
fn listed_retire_commands_run_as_printed() {
    let fx = keyed_fixture("retire");
    let supersede_id = "clm_00000000000000000000000000000004";
    let revoke_id = "clm_00000000000000000000000000000005";
    let mut cli = Cli::new(fx.paths.clone());
    let evidence = add_evidence(&fx, &mut cli);
    // An evidence-basis claim with a shell-hostile title: the supersede
    // command must carry its evidence ids and quote the title.
    let mut claim = approved_claim(supersede_id, "It's $(not) run", "evidence body\n");
    claim.basis = "evidence".into();
    claim.evidence_ids = vec![evidence.clone()];
    claim.verified_digest = String::new();
    claim.verified_digest = claim_verification_digest(&claim).unwrap();
    std::fs::create_dir_all(claim_path(&fx, supersede_id).parent().unwrap()).unwrap();
    std::fs::write(
        claim_path(&fx, supersede_id),
        render_claim_markdown(&claim).unwrap(),
    )
    .unwrap();
    write_unsigned_claim(&fx, revoke_id, "Revoke me", "revoke body\n");

    let report = cli.upgrade_no_prompt();
    assert_eq!(
        unsigned_ids(&report),
        vec![supersede_id.to_string(), revoke_id.to_string()],
        "{report}"
    );
    let supersede = shell_argv(report["unsigned"][0]["supersede"].as_str().unwrap());
    assert!(
        supersede.contains(&"It's $(not) run".to_string()),
        "{supersede:?}"
    );
    assert!(supersede.contains(&evidence), "{supersede:?}");
    let revoke: Vec<String> = shell_argv(report["unsigned"][1]["revoke"].as_str().unwrap())
        .into_iter()
        .map(|arg| {
            if arg == "<reason>" {
                "retired".to_string()
            } else {
                arg
            }
        })
        .collect();

    cli.app.stdin = Box::new(Cursor::new(b"replacement body\n".to_vec()));
    let argv: Vec<&str> = supersede.iter().map(String::as_str).collect();
    let out: Value = serde_json::from_str(&cli.run_ok(&argv)).unwrap();
    assert_eq!(out["status"], "draft", "{out}");
    let argv: Vec<&str> = revoke.iter().map(String::as_str).collect();
    let out: Value = serde_json::from_str(&cli.run_ok(&argv)).unwrap();
    assert_eq!(out["status"], "revoked", "{out}");

    // The superseded claim is retired once the owner approves its
    // replacement; the revoked one is gone from the list now.
    let report = cli.upgrade_no_prompt();
    assert!(
        !unsigned_ids(&report).contains(&revoke_id.to_string()),
        "{report}"
    );
}

#[test]
fn upgrade_after_key_init_migrates_then_lists_a_legacy_approved_claim() {
    let fx = fixture("okf-after-key");
    let id = "clm_dddddddddddddddddddddddddddddddd";
    let mut cli = Cli::new(fx.paths.clone());
    cli.run_owner(&["key", "init"]);
    let verified_at = "2026-07-30T09:00:00Z";
    let mut claim = Claim {
        claim_type: OKF_CLAIM_TYPE.into(),
        id: id.into(),
        tier: "projects".into(),
        status: CLAIM_STATUS_APPROVED.into(),
        title: "Store claim".into(),
        basis: CLAIM_BASIS_OWNER.into(),
        created_at: "2026-07-30T09:00:00Z".into(),
        created_by: "owner".into(),
        verified_at: verified_at.into(),
        verified_by: "owner".into(),
        body: "\nStore body\n".into(),
        ..Claim::default()
    };
    let digest = claim_verification_digest(&claim).unwrap();
    claim.verified_digest = digest.clone();
    let legacy = format!(
        "---\nschema: zbrain.claim/v1\nid: {id}\nstatus: approved\ntitle: Store claim\nbasis: owner\ncreated_at: 2026-07-30T09:00:00Z\ncreated_by: owner\nverified:\n  at: {verified_at}\n  by: owner\n  digest: {digest}\n---\n\nStore body\n"
    );
    std::fs::create_dir_all(claim_path(&fx, id).parent().unwrap()).unwrap();
    std::fs::write(claim_path(&fx, id), legacy).unwrap();

    // Migrated, listed, never signed, and no prompt.
    let report = cli.upgrade_no_prompt();
    assert_eq!(report["migration"]["migrated"], 1, "{report}");
    assert_eq!(report["migration"]["reapproval_required"], 0, "{report}");
    assert_eq!(unsigned_ids(&report), vec![id.to_string()], "{report}");
    let contents = std::fs::read_to_string(claim_path(&fx, id)).unwrap();
    assert!(contents.contains("type: zbrain.claim"), "{contents}");
    assert!(!contents.contains("sig: "), "{contents}");
    assert_eq!(approved_count(&fx), 0);
}

#[test]
fn upgrade_before_key_init_lists_nothing_for_key_init_to_sign() {
    let fx = fixture("no-key");
    let id = "clm_00000000000000000000000000000006";
    write_unsigned_claim(&fx, id, "Pre-key fact", "pre-key body\n");
    let mut cli = Cli::new(fx.paths.clone());
    let report = cli.upgrade_no_prompt();
    assert_eq!(report["owner_key"], false, "{report}");
    assert!(report.get("resign").is_none(), "{report}");
    assert!(report.get("unsigned").is_none(), "{report}");
    let note = report["note"].as_str().unwrap_or_default();
    assert!(note.contains("zbrain key init"), "{report}");
}
