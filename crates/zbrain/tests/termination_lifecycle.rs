//! Termination recording in every commit that terminates a claim (plan
//! termination-head, T3). Revoke and supersede-by-approve append one entry
//! per terminated claim to \`{workspace}/lifecycle/terminations.jsonl\` and
//! advance the owner-signed head in the key directory. A missing key or an
//! unseeded workspace fails closed with no file change; an interrupted write
//! is resolved by the next lifecycle command from the intent file alone.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use sha2::{Digest, Sha256};

use zbrain::approval::{
    action_digest_suffix, compute_challenge_action_digest, ChallengeItem, ChallengePrepare,
    ChallengeStore, CHALLENGE_OPERATION_REVOKE,
};
use zbrain::assets::extract_bundled_assets;
use zbrain::claims::{
    parse_claim_markdown, Claim, ClaimStore, CLAIM_BASIS_OWNER, CLAIM_STATUS_APPROVED,
    CLAIM_STATUS_DRAFT, CLAIM_STATUS_REVOKED, CLAIM_STATUS_SUPERSEDED, OKF_CLAIM_TYPE,
};
use zbrain::cli::{new_app, App, CliError, PromptSource};
use zbrain::clock::{rfc3339, FixedClock};
use zbrain::config::ensure_config;
use zbrain::coordination::set_workspace_generation_test_hook;
use zbrain::mcp::transport::MemoryTransport;
use zbrain::mcp::{McpOptions, Server, ZbrainRegistry};
use zbrain::paths::{Options, Paths};
use zbrain::signing::KeyStore;
use zbrain::workspace::create_workspace;

const WS: &str = "research";
const A: &str = "clm_0000000000000000000000000000f001";
const B: &str = "clm_0000000000000000000000000000f002";
const C: &str = "clm_0000000000000000000000000000f003";
/// The boundary \`termination::append\` runs between the set line and the head.
const HOOK_AFTER_LINE: &str = "termination-after-line";

struct Fixture {
    dir: PathBuf,
    paths: Paths,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(
            self.paths.key_dir.join("heads"),
            std::fs::Permissions::from_mode(0o700),
        );
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn t(day: u32, hour: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, day, hour, 0, 0).unwrap()
}

fn base_fixture(name: &str) -> Fixture {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "zbrain-termination-lifecycle-{}-{}-{name}",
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
    paths.key_dir = dir.join("xdg/zbrain-keys");
    ensure_config(&paths.config_file).unwrap();
    extract_bundled_assets(&paths).unwrap();
    Fixture { dir, paths }
}

/// Key first, then the workspace: \`workspace create\` signs the empty head.
fn fixture(name: &str) -> Fixture {
    let fx = base_fixture(name);
    KeyStore::init(&fx.paths, t(1, 9)).unwrap();
    create_workspace(&fx.paths, WS, &FixedClock::new(t(1, 9))).unwrap();
    fx
}

/// Workspace first, then the key: no head (an unseeded legacy workspace).
fn unseeded_fixture(name: &str) -> Fixture {
    let fx = base_fixture(name);
    create_workspace(&fx.paths, WS, &FixedClock::new(t(1, 9))).unwrap();
    KeyStore::init(&fx.paths, t(1, 9)).unwrap();
    fx
}

fn store_at(fx: &Fixture, at: DateTime<Utc>) -> ClaimStore {
    ClaimStore::with_clock(fx.paths.clone(), Arc::new(FixedClock::new(at)))
}

fn draft(id: &str, title: &str, supersedes: &[&str]) -> Claim {
    Claim {
        claim_type: OKF_CLAIM_TYPE.into(),
        id: id.into(),
        tier: "projects".into(),
        status: CLAIM_STATUS_DRAFT.into(),
        title: title.into(),
        basis: CLAIM_BASIS_OWNER.into(),
        created_at: rfc3339(t(2, 9)),
        created_by: "owner".into(),
        body: format!("{title} body text\n"),
        supersedes: supersedes.iter().map(|id| id.to_string()).collect(),
        ..Claim::default()
    }
}

fn approve_new(fx: &Fixture, id: &str, title: &str) -> Claim {
    store_at(fx, t(2, 9))
        .write_draft(WS, draft(id, title, &[]))
        .unwrap();
    store_at(fx, t(3, 9)).approve(WS, id).unwrap()
}

fn claim_path(fx: &Fixture, id: &str) -> PathBuf {
    fx.paths
        .workspaces_dir
        .join(WS)
        .join("wiki/projects")
        .join(format!("{id}.md"))
}

fn read_claim(fx: &Fixture, id: &str) -> Claim {
    let bytes = std::fs::read(claim_path(fx, id)).unwrap();
    parse_claim_markdown("projects", &format!("projects/{id}.md"), &bytes).unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn head_dir(fx: &Fixture) -> PathBuf {
    let real = std::fs::canonicalize(&fx.paths.runtime_dir).unwrap();
    fx.paths
        .key_dir
        .join("heads")
        .join(sha256_hex(real.as_os_str().as_encoded_bytes()))
}

fn head_path(fx: &Fixture, workspace: &str) -> PathBuf {
    head_dir(fx).join(format!("{workspace}.yaml"))
}

fn intent_path(fx: &Fixture) -> PathBuf {
    head_dir(fx).join(format!("{WS}.pending"))
}

fn set_path(fx: &Fixture) -> PathBuf {
    fx.paths
        .workspaces_dir
        .join(WS)
        .join("lifecycle/terminations.jsonl")
}

fn set_bytes(fx: &Fixture) -> Vec<u8> {
    std::fs::read(set_path(fx)).unwrap_or_default()
}

fn set_lines(fx: &Fixture) -> Vec<serde_json::Value> {
    String::from_utf8(set_bytes(fx))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn head_field(fx: &Fixture, workspace: &str, field: &str) -> String {
    let text = std::fs::read_to_string(head_path(fx, workspace)).unwrap();
    text.lines()
        .find_map(|line| line.strip_prefix(&format!("{field}: ")))
        .unwrap_or_else(|| panic!("head has no {field}: {text}"))
        .trim_matches('"')
        .to_string()
}

/// The head counter, and that it signs exactly the set bytes on disk.
fn head_counter(fx: &Fixture) -> u64 {
    assert_eq!(
        head_field(fx, WS, "set_digest"),
        sha256_hex(&set_bytes(fx)),
        "head does not sign the set on disk"
    );
    head_field(fx, WS, "counter").parse().unwrap()
}

/// The canonical set line for one entry, as \`termination.rs\` encodes it.
fn entry_line(id: &str, digest: &str, kind: &str, at: &str) -> Vec<u8> {
    let mut line = format!(
        r#"{{"workspace":"{WS}","id":"{id}","digest":"{digest}","kind":"{kind}","at":"{at}","by":"owner"}}"#
    )
    .into_bytes();
    line.push(b'\n');
    line
}

/// Hand-writes the intent an interrupted append leaves for \`line\`.
fn write_intent(fx: &Fixture, line: &[u8]) {
    let path = intent_path(fx);
    let mut body = format!("{}\n", sha256_hex(line)).into_bytes();
    body.extend_from_slice(line);
    std::fs::write(&path, body).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn append_set(fx: &Fixture, bytes: &[u8]) {
    let mut all = set_bytes(fx);
    all.extend_from_slice(bytes);
    let path = set_path(fx);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::set_permissions(
        path.parent().unwrap(),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    std::fs::write(&path, all).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// Every file and directory under the fixture root (runtime and key dir),
/// with bytes and mode.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (Vec<u8>, u32)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let mode = meta.permissions().mode();
            if meta.is_dir() {
                out.insert(path.clone(), (Vec::new(), mode));
                stack.push(path);
            } else {
                out.insert(path.clone(), (std::fs::read(&path).unwrap(), mode));
            }
        }
    }
    out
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
}

impl Cli {
    fn new(fx: &Fixture, at: DateTime<Utc>) -> Self {
        let out = SharedOut::default();
        let mut app = new_app(fx.paths.clone());
        app.stdout = Box::new(out.clone());
        app.stderr = Box::new(SharedOut::default());
        app.stdin = Box::new(Cursor::new(Vec::new()));
        app.prompt = PromptSource::Scripted(Vec::new());
        app.clock = Arc::new(FixedClock::new(at));
        Self { app, out }
    }

    fn run(&mut self, list: &[&str]) -> Result<String, CliError> {
        self.out.0.borrow_mut().clear();
        let argv: Vec<String> = list.iter().map(|value| value.to_string()).collect();
        self.app.run(&argv)?;
        Ok(String::from_utf8(self.out.0.borrow().clone()).unwrap())
    }

    fn revoke(&mut self, id: &str) -> Result<String, CliError> {
        self.run(&["claim", "revoke", id, "--reason", "owner withdrew it"])
    }

    /// Answers the owner ceremony with the digest suffix the CLI asks for.
    fn approve(&mut self, id: &str) -> Result<String, CliError> {
        let store = ClaimStore::with_clock(self.app.paths.clone(), self.app.clock.clone());
        let prepare = store.approve_challenge_prepare(WS, id).unwrap();
        let suffix = action_digest_suffix(&compute_challenge_action_digest(&prepare)).to_string();
        self.app.prompt = PromptSource::Scripted(vec![suffix]);
        self.run(&["claim", "approve", id])
    }
}

fn assert_entry(entry: &serde_json::Value, id: &str, digest: &str, kind: &str, at: DateTime<Utc>) {
    assert_eq!(entry["workspace"], WS, "{entry}");
    assert_eq!(entry["id"], id, "{entry}");
    assert_eq!(entry["digest"], digest, "{entry}");
    assert_eq!(entry["kind"], kind, "{entry}");
    assert_eq!(entry["at"], rfc3339(at), "{entry}");
    assert!(
        entry["by"].as_str().is_some_and(|by| !by.is_empty()),
        "{entry}"
    );
}

// --- lifecycle_* -----------------------------------------------------------

#[test]
fn lifecycle_revoke_appends_and_signs_head() {
    let fx = fixture("revoke");
    let approved = approve_new(&fx, A, "Refund policy");
    assert_eq!(head_counter(&fx), 0);
    Cli::new(&fx, t(4, 9)).revoke(A).unwrap();

    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_REVOKED);
    let lines = set_lines(&fx);
    assert_eq!(lines.len(), 1);
    assert_entry(&lines[0], A, &approved.verified_digest, "revoked", t(4, 9));
    assert_eq!(head_counter(&fx), 1);
    assert!(!intent_path(&fx).exists());
    let mode = std::fs::metadata(set_path(&fx))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn lifecycle_revoke_without_key_fails_closed() {
    for case in ["missing", "loose"] {
        let fx = fixture(case);
        approve_new(&fx, A, "Refund policy");
        store_at(&fx, t(4, 8))
            .write_draft(WS, draft(C, "Returns policy", &[A]))
            .unwrap();
        // Start from a clean index so a stray dirty marker shows in the snapshot.
        Cli::new(&fx, t(4, 9)).run(&["reindex"]).unwrap();
        let key_dir = fx.paths.key_dir.clone();
        let hidden = fx.dir.join("hidden-keys");
        match case {
            "missing" => std::fs::rename(&key_dir, &hidden).unwrap(),
            _ => std::fs::set_permissions(
                key_dir.join(zbrain::signing::PRIVATE_KEY_FILE),
                std::fs::Permissions::from_mode(0o644),
            )
            .unwrap(),
        }
        let before = snapshot(&fx.dir);
        let err = Cli::new(&fx, t(4, 9)).revoke(A).unwrap_err();
        let after = snapshot(&fx.dir);
        assert!(
            before == after,
            "{case}: files changed after a refused revoke: {err}"
        );
        assert!(err.to_string().contains("key"), "{case}: {err}");
        let err = Cli::new(&fx, t(4, 9)).approve(C).unwrap_err();
        assert!(
            before == snapshot(&fx.dir),
            "{case}: files changed after a refused supersede: {err}"
        );
        assert!(err.to_string().contains("key"), "{case}: {err}");
        assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_APPROVED);
        assert_eq!(read_claim(&fx, C).status, CLAIM_STATUS_DRAFT);
    }
}

#[test]
fn lifecycle_successor_approve_appends() {
    let fx = fixture("successor");
    let old_a = approve_new(&fx, A, "Refund policy");
    let old_b = approve_new(&fx, B, "Return window");
    store_at(&fx, t(4, 8))
        .write_draft(WS, draft(C, "Returns policy", &[A, B]))
        .unwrap();
    Cli::new(&fx, t(4, 9)).approve(C).unwrap();

    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_SUPERSEDED);
    assert_eq!(read_claim(&fx, B).status, CLAIM_STATUS_SUPERSEDED);
    assert_eq!(read_claim(&fx, C).status, CLAIM_STATUS_APPROVED);
    let lines = set_lines(&fx);
    assert_eq!(lines.len(), 2);
    assert_entry(&lines[0], A, &old_a.verified_digest, "superseded", t(4, 9));
    assert_entry(&lines[1], B, &old_b.verified_digest, "superseded", t(4, 9));
    assert_eq!(head_counter(&fx), 2);
    assert!(!intent_path(&fx).exists());
}

/// Drives \`claim_lifecycle apply\` through the real MCP server.
fn mcp_apply(fx: &Fixture, challenge_id: &str, token: &str) -> serde_json::Value {
    let call = serde_json::json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "claim_lifecycle", "arguments": {
            "operation": "apply", "workspace": WS,
            "challenge_id": challenge_id, "token": token,
        }},
    });
    let requests = format!(
        "{}\n{}\n{}\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"zbrain-termination-lifecycle","version":"0"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        call,
    );
    let registry = ZbrainRegistry::new(fx.paths.clone(), Box::new(FixedClock::new(t(4, 9))));
    let mut server = Server::new(
        registry,
        McpOptions {
            version: "termination-lifecycle".to_string(),
            ..Default::default()
        },
    );
    let mut transport = MemoryTransport::with_requests(requests.into_bytes());
    server.run(&mut transport).unwrap();
    let frames: Vec<String> = String::from_utf8(transport.into_writer())
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    serde_json::from_str(&frames[1]).unwrap()
}

#[test]
fn lifecycle_mcp_apply_appends() {
    let fx = fixture("mcp");
    let approved = approve_new(&fx, A, "Refund policy");
    let store = store_at(&fx, t(4, 9));
    let prepared = store
        .prepare_challenge(
            WS,
            ChallengePrepare {
                workspace: WS.into(),
                operation: CHALLENGE_OPERATION_REVOKE.into(),
                claim_id: A.into(),
                revoke_reason: "owner withdrew it".into(),
                prior_verification_digest: approved.verified_digest.clone(),
                ..ChallengePrepare::default()
            },
        )
        .unwrap();
    let granted = ChallengeStore::with_clock(fx.paths.clone(), Arc::new(FixedClock::new(t(4, 9))))
        .grant(WS, &prepared.challenge.id)
        .unwrap();
    let response = mcp_apply(&fx, &prepared.challenge.id, &granted.token);
    assert!(
        response.get("error").is_none() && response["result"]["isError"] != true,
        "{response}"
    );
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_REVOKED);
    let lines = set_lines(&fx);
    assert_eq!(lines.len(), 1);
    assert_entry(&lines[0], A, &approved.verified_digest, "revoked", t(4, 9));
    assert_eq!(head_counter(&fx), 1);
}

#[test]
fn lifecycle_batch_apply_appends() {
    // Batch apply binds plain approves only: a superseding item is refused
    // at prepare, so a batch never terminates a claim. It still commits
    // through `commit_approve_unlocked` and resolves a pending termination
    // intent first, which is what this test pins.
    let fx = fixture("batch");
    let approved = approve_new(&fx, A, "Refund policy");
    store_at(&fx, t(4, 8))
        .write_draft(WS, draft(C, "Returns policy", &[A]))
        .unwrap();
    store_at(&fx, t(4, 8))
        .write_draft(WS, draft(B, "Return window", &[]))
        .unwrap();
    let store = store_at(&fx, t(4, 9));
    let item = |id: &str| ChallengeItem {
        claim_id: id.into(),
        ..ChallengeItem::default()
    };
    let refused = store
        .prepare_batch_challenge(WS, vec![item(C)])
        .unwrap_err();
    assert!(refused.to_string().contains("superseded"), "{refused}");

    // A crash left an intent and its line: the batch apply accepts them.
    let line = entry_line(A, &approved.verified_digest, "revoked", &rfc3339(t(4, 9)));
    write_intent(&fx, &line);
    append_set(&fx, &line);
    let prepared = store.prepare_batch_challenge(WS, vec![item(B)]).unwrap();
    let granted = ChallengeStore::with_clock(fx.paths.clone(), Arc::new(FixedClock::new(t(4, 9))))
        .grant_items(WS, &prepared.challenge.id, &[B.to_string()], &[])
        .unwrap();
    let result = store
        .apply_challenge_batch(
            WS,
            &prepared.challenge.id,
            &granted.token,
            Default::default(),
        )
        .unwrap();
    assert_eq!(result.items[0].status, "applied", "{:?}", result.items[0]);
    assert_eq!(read_claim(&fx, B).status, CLAIM_STATUS_APPROVED);
    assert_eq!(set_bytes(&fx), line);
    assert_eq!(head_counter(&fx), 1);
    assert!(!intent_path(&fx).exists());
}

#[test]
fn lifecycle_terminating_commit_refuses_unseeded() {
    let fx = unseeded_fixture("unseeded");
    approve_new(&fx, A, "Refund policy");
    assert!(!head_path(&fx, WS).exists());
    // Start from a clean index so a stray dirty marker shows in the snapshot.
    Cli::new(&fx, t(4, 9)).run(&["reindex"]).unwrap();

    let before = snapshot(&fx.dir);
    let err = store_at(&fx, t(4, 9))
        .revoke(WS, A, "owner withdrew it")
        .unwrap_err();
    assert!(err.to_string().contains("zbrain upgrade"), "{err}");
    assert!(before == snapshot(&fx.dir), "revoke changed files: {err}");

    let err = Cli::new(&fx, t(4, 9)).revoke(A).unwrap_err();
    assert!(err.to_string().contains("zbrain upgrade"), "{err}");
    assert!(
        before == snapshot(&fx.dir),
        "CLI revoke changed files: {err}"
    );

    store_at(&fx, t(4, 8))
        .write_draft(WS, draft(C, "Returns policy", &[A]))
        .unwrap();
    Cli::new(&fx, t(4, 9)).run(&["reindex"]).unwrap();
    let before = snapshot(&fx.dir);
    let err = store_at(&fx, t(4, 9)).approve(WS, C).unwrap_err();
    assert!(err.to_string().contains("zbrain upgrade"), "{err}");
    assert!(
        before == snapshot(&fx.dir),
        "supersede changed files: {err}"
    );
    let err = Cli::new(&fx, t(4, 9)).approve(C).unwrap_err();
    assert!(err.to_string().contains("zbrain upgrade"), "{err}");
    assert!(
        before == snapshot(&fx.dir),
        "CLI supersede changed files: {err}"
    );
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_APPROVED);
    assert_eq!(read_claim(&fx, C).status, CLAIM_STATUS_DRAFT);
}

#[test]
fn lifecycle_plain_approve_allowed_unseeded() {
    let fx = unseeded_fixture("plain");
    let approved = approve_new(&fx, A, "Refund policy");
    assert_eq!(approved.status, CLAIM_STATUS_APPROVED);
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_APPROVED);
    assert!(!set_path(&fx).exists());
    assert!(!head_path(&fx, WS).exists());
}

#[test]
fn lifecycle_duplicate_is_noop() {
    // Supersede path: the set already holds both entries (a crash after the
    // last head write, before the journal); the re-run appends nothing.
    let fx = fixture("duplicate");
    approve_new(&fx, A, "Refund policy");
    approve_new(&fx, B, "Return window");
    store_at(&fx, t(4, 8))
        .write_draft(WS, draft(C, "Returns policy", &[A, B]))
        .unwrap();
    let pre: Vec<Vec<u8>> = [A, B, C]
        .iter()
        .map(|id| std::fs::read(claim_path(&fx, id)).unwrap())
        .collect();
    Cli::new(&fx, t(4, 9)).approve(C).unwrap();
    let set = set_bytes(&fx);
    let head = std::fs::read(head_path(&fx, WS)).unwrap();
    for (id, bytes) in [A, B, C].iter().zip(&pre) {
        std::fs::write(claim_path(&fx, id), bytes).unwrap();
    }

    Cli::new(&fx, t(5, 9)).approve(C).unwrap();
    assert_eq!(set_bytes(&fx), set);
    assert_eq!(std::fs::read(head_path(&fx, WS)).unwrap(), head);
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_SUPERSEDED);
    assert_eq!(read_claim(&fx, B).status, CLAIM_STATUS_SUPERSEDED);
    assert_eq!(read_claim(&fx, C).status, CLAIM_STATUS_APPROVED);
}

#[test]
fn lifecycle_duplicate_id_other_digest_is_noop() {
    // The id is already terminated; a later cycle on the same id at another
    // digest (the approved bytes back with tampered content and a recomputed
    // digest) leaves the set and head alone and still writes the claim.
    let fx = fixture("duplicate-id");
    approve_new(&fx, A, "Refund policy");
    let approved = std::fs::read(claim_path(&fx, A)).unwrap();
    Cli::new(&fx, t(4, 9)).revoke(A).unwrap();
    let set = set_bytes(&fx);
    let head = std::fs::read(head_path(&fx, WS)).unwrap();
    assert_eq!(set_lines(&fx).len(), 1);

    std::fs::write(claim_path(&fx, A), &approved).unwrap();
    let mut claim = read_claim(&fx, A);
    claim.body = "tampered body text\n".into();
    claim.verified_digest = zbrain::claims::claim_verification_digest(&claim).unwrap();
    std::fs::write(
        claim_path(&fx, A),
        zbrain::claims::render_claim_markdown(&claim).unwrap(),
    )
    .unwrap();
    assert_ne!(
        read_claim(&fx, A).verified_digest,
        set_lines(&fx)[0]["digest"].as_str().unwrap()
    );

    Cli::new(&fx, t(5, 9)).revoke(A).unwrap();
    assert_eq!(set_bytes(&fx), set);
    assert_eq!(std::fs::read(head_path(&fx, WS)).unwrap(), head);
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_REVOKED);
    assert!(!intent_path(&fx).exists());
}

// --- head_* ----------------------------------------------------------------

#[test]
fn head_create_signs_empty_head() {
    let fx = fixture("create");
    let head = head_path(&fx, WS);
    assert!(head.exists(), "workspace create wrote no head");
    assert_eq!(
        std::fs::metadata(&head).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(head_counter(&fx), 0);
    assert_eq!(head_field(&fx, WS, "set_digest"), sha256_hex(b""));
    assert_eq!(head_field(&fx, WS, "signed_at"), rfc3339(t(1, 9)));
    assert!(!set_path(&fx).exists());

    Cli::new(&fx, t(2, 9))
        .run(&["workspace", "create", "other"])
        .unwrap();
    assert_eq!(head_field(&fx, "other", "counter"), "0");

    // No key: the workspace is created and no head is written.
    let keyless = base_fixture("create-keyless");
    create_workspace(&keyless.paths, WS, &FixedClock::new(t(1, 9))).unwrap();
    assert!(keyless.paths.workspaces_dir.join(WS).is_dir());
    assert!(!keyless.paths.key_dir.exists());
}

#[test]
fn head_create_accepts_verified_empty_rerun() {
    let fx = fixture("create-rerun");
    let head = std::fs::read(head_path(&fx, WS)).unwrap();
    std::fs::rename(fx.paths.workspaces_dir.join(WS), fx.dir.join("moved")).unwrap();
    create_workspace(&fx.paths, WS, &FixedClock::new(t(2, 9))).unwrap();
    assert!(fx.paths.workspaces_dir.join(WS).is_dir());
    assert_eq!(std::fs::read(head_path(&fx, WS)).unwrap(), head);
    // An existing directory is still refused.
    assert!(create_workspace(&fx.paths, WS, &FixedClock::new(t(2, 9))).is_err());
}

#[test]
fn head_create_refuses_nonempty() {
    let fx = fixture("create-nonempty");
    approve_new(&fx, A, "Refund policy");
    Cli::new(&fx, t(4, 9)).revoke(A).unwrap();
    let head = std::fs::read(head_path(&fx, WS)).unwrap();
    std::fs::rename(fx.paths.workspaces_dir.join(WS), fx.dir.join("moved")).unwrap();
    let err = create_workspace(&fx.paths, WS, &FixedClock::new(t(5, 9))).unwrap_err();
    assert!(err.to_string().contains("termination"), "{err}");
    assert!(!fx.paths.workspaces_dir.join(WS).exists());
    assert_eq!(std::fs::read(head_path(&fx, WS)).unwrap(), head);
}

#[test]
fn head_crash_after_head_rerun_completes() {
    // Crash after the head write, before the canonical write: the claim is
    // still approved on disk while the set already holds its entry.
    let fx = fixture("crash-after-head");
    approve_new(&fx, A, "Refund policy");
    let approved_bytes = std::fs::read(claim_path(&fx, A)).unwrap();
    Cli::new(&fx, t(4, 9)).revoke(A).unwrap();
    std::fs::write(claim_path(&fx, A), &approved_bytes).unwrap();
    let set = set_bytes(&fx);
    let head = std::fs::read(head_path(&fx, WS)).unwrap();
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_APPROVED);

    Cli::new(&fx, t(5, 9)).revoke(A).unwrap();
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_REVOKED);
    assert_eq!(set_bytes(&fx), set);
    assert_eq!(std::fs::read(head_path(&fx, WS)).unwrap(), head);
    assert_eq!(head_counter(&fx), 1);
}

// --- intent_* --------------------------------------------------------------

#[test]
fn intent_matching_line_accepted() {
    // Crash after the intent and the line, before the head: the re-run
    // accepts the line, finds its own entry a duplicate, and completes.
    let fx = fixture("intent-match");
    let approved = approve_new(&fx, A, "Refund policy");
    let line = entry_line(A, &approved.verified_digest, "revoked", &rfc3339(t(4, 9)));
    write_intent(&fx, &line);
    append_set(&fx, &line);

    Cli::new(&fx, t(5, 9)).revoke(A).unwrap();
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_REVOKED);
    assert_eq!(set_bytes(&fx), line);
    assert_eq!(head_counter(&fx), 1);
    assert!(!intent_path(&fx).exists());
}

#[test]
fn intent_without_line_discarded() {
    let fx = fixture("intent-no-line");
    let approved = approve_new(&fx, A, "Refund policy");
    let stale = entry_line(A, &approved.verified_digest, "revoked", &rfc3339(t(4, 9)));
    write_intent(&fx, &stale);

    Cli::new(&fx, t(5, 9)).revoke(A).unwrap();
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_REVOKED);
    let lines = set_lines(&fx);
    assert_eq!(lines.len(), 1);
    assert_entry(&lines[0], A, &approved.verified_digest, "revoked", t(5, 9));
    assert_eq!(head_counter(&fx), 1);
    assert!(!intent_path(&fx).exists());
}

#[test]
fn intent_torn_line_truncated() {
    let fx = fixture("intent-torn");
    let approved = approve_new(&fx, A, "Refund policy");
    let line = entry_line(A, &approved.verified_digest, "revoked", &rfc3339(t(4, 9)));
    write_intent(&fx, &line);

    // A torn tail that is not a prefix of the intended line fails closed.
    append_set(&fx, b"{\"workspace\":\"other");
    let before = snapshot(&fx.dir);
    assert!(Cli::new(&fx, t(5, 9)).revoke(A).is_err());
    assert!(
        before == snapshot(&fx.dir),
        "a foreign torn tail changed files"
    );

    // A torn prefix of the intended line is truncated, then the revoke runs.
    std::fs::write(set_path(&fx), &line[..line.len() / 2]).unwrap();
    Cli::new(&fx, t(5, 9)).revoke(A).unwrap();
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_REVOKED);
    let lines = set_lines(&fx);
    assert_eq!(lines.len(), 1);
    assert_entry(&lines[0], A, &approved.verified_digest, "revoked", t(5, 9));
    assert_eq!(head_counter(&fx), 1);
    assert!(!intent_path(&fx).exists());
}

#[test]
fn intent_multi_supersede_crash() {
    // A two-claim supersede is interrupted after the first entry's head and
    // the second entry's line: each entry runs its own cycle, so the re-run
    // accepts the second line and completes the journal.
    let fx = fixture("intent-multi");
    let old_a = approve_new(&fx, A, "Refund policy");
    let old_b = approve_new(&fx, B, "Return window");
    store_at(&fx, t(4, 8))
        .write_draft(WS, draft(C, "Returns policy", &[A, B]))
        .unwrap();

    let me = std::thread::current().id();
    let calls = Arc::new(AtomicUsize::new(0));
    let heads = head_dir(&fx);
    let hook_calls = calls.clone();
    set_workspace_generation_test_hook(
        HOOK_AFTER_LINE,
        Some(Box::new(move || {
            if std::thread::current().id() == me && hook_calls.fetch_add(1, Ordering::SeqCst) == 1 {
                // Simulated crash: the head write that follows fails.
                std::fs::set_permissions(&heads, std::fs::Permissions::from_mode(0o500)).unwrap();
            }
        })),
    );
    let crashed = Cli::new(&fx, t(4, 9)).approve(C);
    set_workspace_generation_test_hook(HOOK_AFTER_LINE, None);
    std::fs::set_permissions(head_dir(&fx), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        crashed.is_err(),
        "the simulated crash did not interrupt the commit"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(set_lines(&fx).len(), 2);
    assert_eq!(head_field(&fx, WS, "counter"), "1");
    assert!(intent_path(&fx).exists());
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_APPROVED);
    assert_eq!(read_claim(&fx, B).status, CLAIM_STATUS_APPROVED);
    assert_eq!(read_claim(&fx, C).status, CLAIM_STATUS_DRAFT);

    Cli::new(&fx, t(5, 9)).approve(C).unwrap();
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_SUPERSEDED);
    assert_eq!(read_claim(&fx, B).status, CLAIM_STATUS_SUPERSEDED);
    assert_eq!(read_claim(&fx, C).status, CLAIM_STATUS_APPROVED);
    let lines = set_lines(&fx);
    assert_eq!(lines.len(), 2);
    assert_entry(&lines[0], A, &old_a.verified_digest, "superseded", t(4, 9));
    assert_entry(&lines[1], B, &old_b.verified_digest, "superseded", t(4, 9));
    assert_eq!(head_counter(&fx), 2);
    assert!(!intent_path(&fx).exists());
}

// --- rotate_* and doctor_* (T5b) -------------------------------------------

/// Deletes the owner private key: the loss `key init --recover` is for.
fn lose_private_key(fx: &Fixture) {
    std::fs::remove_file(fx.paths.key_dir.join("approval.ed25519")).unwrap();
}

/// Runs `key init --recover` and types back the key id it prints.
fn recover(fx: &Fixture, at: DateTime<Utc>) -> Result<serde_json::Value, CliError> {
    let mut cli = Cli::new(fx, at);
    let printed = SharedOut::default();
    cli.app.stderr = Box::new(printed.clone());
    cli.app.prompt = PromptSource::Live(Box::new(move || {
        let text = String::from_utf8(printed.0.borrow().clone()).unwrap();
        text.split("new key id: ")
            .nth(1)
            .and_then(|rest| rest.lines().next())
            .expect("recover must print the new key id")
            .trim()
            .to_string()
    }));
    let out = cli.run(&["key", "init", "--recover"])?;
    Ok(serde_json::from_str(&out).unwrap())
}

/// Runs `doctor` and returns its exit code and its findings joined.
fn doctor(fx: &Fixture, at: DateTime<Utc>) -> (i32, String) {
    let mut cli = Cli::new(fx, at);
    let code = match cli.run(&["doctor", "--workspace", WS]) {
        Ok(_) => 0,
        Err(err) => err.exit_code(),
    };
    let out = String::from_utf8(cli.out.0.borrow().clone()).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|err| panic!("{err}: {out}"));
    let findings = parsed["findings"]
        .as_array()
        .unwrap_or_else(|| panic!("no findings: {out}"))
        .iter()
        .map(|finding| finding.as_str().unwrap().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    (code, findings)
}

/// Approves A and revokes it: a seeded workspace with one set entry.
fn revoked_fixture(name: &str) -> (Fixture, Claim) {
    let fx = fixture(name);
    let approved = approve_new(&fx, A, "Refund policy");
    Cli::new(&fx, t(4, 9)).revoke(A).unwrap();
    assert_eq!(head_counter(&fx), 1);
    (fx, approved)
}

#[test]
fn rotate_verifies_before_resign() {
    let (fx, _) = revoked_fixture("rotate-verify");
    let old_key = head_field(&fx, WS, "key_id");
    let set = set_bytes(&fx);
    // A writer empties the set: re-signing now would launder the removal.
    std::fs::write(set_path(&fx), b"").unwrap();
    lose_private_key(&fx);
    let before = snapshot(&fx.dir);
    let err = recover(&fx, t(5, 9)).expect_err("recover must refuse a head that does not verify");
    assert!(
        err.to_string().contains("termination") && err.to_string().contains(WS),
        "{err}"
    );
    assert_eq!(snapshot(&fx.dir), before, "a refused recover changed files");

    // With the set restored the head verifies under the retired key, so the
    // recovery commits and re-signs it under the new key, unchanged.
    std::fs::write(set_path(&fx), &set).unwrap();
    let digest = head_field(&fx, WS, "set_digest");
    let report = recover(&fx, t(5, 9)).unwrap();
    let new_key = report["key_id"].as_str().unwrap().to_string();
    assert_ne!(new_key, old_key);
    assert_eq!(head_field(&fx, WS, "key_id"), new_key);
    assert_eq!(head_field(&fx, WS, "set_digest"), digest);
    assert_eq!(head_counter(&fx), 1);
    assert_eq!(head_field(&fx, WS, "signed_at"), rfc3339(t(5, 9)));
}

#[test]
fn rotate_refuses_revoked_key_head() {
    let (fx, _) = revoked_fixture("rotate-revoked");
    let key_id = head_field(&fx, WS, "key_id");
    let public = std::fs::read_to_string(fx.paths.key_dir.join("approval.pub")).unwrap();
    // No CLI marks a key revoked (NG8): the owner edits the anchor by hand.
    let state = fx.paths.key_dir.join("approval.keys.yaml");
    std::fs::write(
        &state,
        format!(
            "schema: zbrain.approval-keys/v1\nkeys:\n  - key_id: \"{key_id}\"\n    alg: ed25519\n    public_key: \"{}\"\n    state: revoked\n    created_at: \"{}\"\n    revoked_at: \"{}\"\n",
            public.trim(),
            rfc3339(t(1, 9)),
            rfc3339(t(4, 10)),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o600)).unwrap();
    lose_private_key(&fx);

    let (code, findings) = doctor(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings}");
    assert!(findings.contains("key refused at signed_at"), "{findings}");

    let before = snapshot(&fx.dir);
    let err = recover(&fx, t(5, 9)).expect_err("a head signed by a revoked key must fail closed");
    assert!(err.to_string().contains("revoked"), "{err}");
    assert_eq!(snapshot(&fx.dir), before, "a refused recover changed files");
}

#[test]
fn rotate_then_revoke_appends() {
    let (fx, _) = revoked_fixture("rotate-append");
    approve_new(&fx, B, "Return window");
    let digest = head_field(&fx, WS, "set_digest");
    lose_private_key(&fx);
    let report = recover(&fx, t(5, 9)).unwrap();
    let new_key = report["key_id"].as_str().unwrap().to_string();
    assert_eq!(head_field(&fx, WS, "key_id"), new_key);
    assert_eq!(head_field(&fx, WS, "set_digest"), digest);

    Cli::new(&fx, t(6, 9)).revoke(B).unwrap();
    let lines = set_lines(&fx);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1]["id"], B);
    assert_eq!(head_counter(&fx), 2);
    assert_eq!(head_field(&fx, WS, "key_id"), new_key);
    assert_eq!(read_claim(&fx, B).status, CLAIM_STATUS_REVOKED);
}

#[test]
fn doctor_names_head_mismatch() {
    let (fx, _) = revoked_fixture("doctor-mismatch");
    // Same line count, different bytes: the termination time moved.
    let edited = String::from_utf8(set_bytes(&fx))
        .unwrap()
        .replace(&rfc3339(t(4, 9)), &rfc3339(t(28, 9)));
    std::fs::write(set_path(&fx), edited).unwrap();
    let (code, findings) = doctor(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings}");
    assert!(
        findings.contains("termination head: set digest differs from the head"),
        "{findings}"
    );
}

#[test]
fn doctor_names_set_without_head() {
    let (fx, _) = revoked_fixture("doctor-no-head");
    std::fs::remove_file(head_path(&fx, WS)).unwrap();
    let (code, findings) = doctor(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings}");
    assert!(
        findings.contains("termination head: set without a head"),
        "{findings}"
    );
}

#[test]
fn doctor_names_head_without_set() {
    let (fx, _) = revoked_fixture("doctor-no-set");
    std::fs::remove_file(set_path(&fx)).unwrap();
    let (code, findings) = doctor(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings}");
    assert!(
        findings.contains("termination head: head counter 1 > 0 without a set"),
        "{findings}"
    );
}

#[test]
fn doctor_names_pending_intent() {
    let (fx, approved) = revoked_fixture("doctor-intent");
    write_intent(
        &fx,
        &entry_line(B, &approved.verified_digest, "revoked", &rfc3339(t(5, 9))),
    );
    let (code, findings) = doctor(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings}");
    assert!(
        findings.contains("termination head: pending intent"),
        "{findings}"
    );
}

#[test]
fn doctor_names_bad_signature() {
    let (fx, _) = revoked_fixture("doctor-bad-sig");
    let path = head_path(&fx, WS);
    let text = std::fs::read_to_string(&path).unwrap();
    let sig = head_field(&fx, WS, "sig");
    let flipped = if sig.starts_with('A') {
        sig.replacen('A', "B", 1)
    } else {
        format!("A{}", &sig[1..])
    };
    std::fs::write(&path, text.replace(&sig, &flipped)).unwrap();
    let (code, findings) = doctor(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings}");
    assert!(
        findings.contains("termination head: bad signature"),
        "{findings}"
    );
}

#[test]
fn doctor_names_unseeded_workspace() {
    let fx = unseeded_fixture("doctor-unseeded");
    let (code, findings) = doctor(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings}");
    assert!(
        findings.contains("termination head: workspace research is not seeded"),
        "{findings}"
    );
}

#[test]
fn doctor_prints_revoke_for_terminated_approved() {
    let fx = fixture("doctor-revoke-hint");
    approve_new(&fx, A, "Refund policy");
    let approved_bytes = std::fs::read(claim_path(&fx, A)).unwrap();
    Cli::new(&fx, t(4, 9)).revoke(A).unwrap();
    // The approved bytes come back (a crash before the canonical write, or a
    // writer restoring them): the set already terminates the id.
    std::fs::write(claim_path(&fx, A), &approved_bytes).unwrap();
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_APPROVED);

    let (code, findings) = doctor(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings}");
    let prefix = format!("zbrain claim revoke --workspace {WS} {A}");
    let command = findings
        .lines()
        .find_map(|line| line.find(&prefix).map(|at| &line[at..]))
        .unwrap_or_else(|| panic!("no revoke command for {A}: {findings}"))
        .to_string();

    // The printed command runs as printed and finishes the termination.
    let argv = shell_words(&command);
    assert_eq!(argv[0], "zbrain");
    let args: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
    Cli::new(&fx, t(5, 9)).run(&args).unwrap();
    assert_eq!(read_claim(&fx, A).status, CLAIM_STATUS_REVOKED);
    assert_eq!(head_counter(&fx), 1);
    let (_, findings) = doctor(&fx, t(5, 10));
    assert!(!findings.contains("zbrain claim revoke"), "{findings}");
}

/// Splits a printed command on spaces, honouring single quotes.
fn shell_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for ch in command.chars() {
        match ch {
            '\'' => quoted = !quoted,
            ' ' if !quoted => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            _ => word.push(ch),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

#[test]
fn doctor_next_action_names_head_findings_on_a_fresh_index() {
    let (fx, approved) = revoked_fixture("doctor-next-action");
    let mut cli = Cli::new(&fx, t(5, 9));
    cli.run(&["reindex", "--workspace", WS]).unwrap();
    let (code, findings) = doctor(&fx, t(5, 9));
    assert_eq!((code, findings.as_str()), (0, ""));
    write_intent(
        &fx,
        &entry_line(B, &approved.verified_digest, "revoked", &rfc3339(t(5, 9))),
    );
    let mut cli = Cli::new(&fx, t(5, 9));
    let code = match cli.run(&["doctor", "--workspace", WS]) {
        Ok(_) => 0,
        Err(err) => err.exit_code(),
    };
    let out = String::from_utf8(cli.out.0.borrow().clone()).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(code, 2, "{out}");
    assert_eq!(parsed["findings"].as_array().unwrap().len(), 1, "{out}");
    assert_eq!(
        parsed["next_action"], "review termination head findings",
        "{out}"
    );
}

/// Runs `doctor` and returns its exit code, findings and next action.
fn doctor_full(fx: &Fixture, at: DateTime<Utc>) -> (i32, Vec<String>, String) {
    let mut cli = Cli::new(fx, at);
    let code = match cli.run(&["doctor", "--workspace", WS]) {
        Ok(_) => 0,
        Err(err) => err.exit_code(),
    };
    let out = String::from_utf8(cli.out.0.borrow().clone()).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|err| panic!("{err}: {out}"));
    let findings = parsed["findings"]
        .as_array()
        .unwrap_or_else(|| panic!("no findings: {out}"))
        .iter()
        .map(|finding| finding.as_str().unwrap().to_string())
        .collect();
    (
        code,
        findings,
        parsed["next_action"].as_str().unwrap().to_string(),
    )
}

const HEAD_ACTION: &str = "review termination head findings";

#[test]
fn doctor_next_action_names_head_findings_after_a_failed_reindex() {
    let (fx, _) = revoked_fixture("doctor-after-reindex");
    Cli::new(&fx, t(5, 9))
        .run(&["reindex", "--workspace", WS])
        .unwrap();
    let edited = String::from_utf8(set_bytes(&fx))
        .unwrap()
        .replace(&rfc3339(t(4, 9)), &rfc3339(t(28, 9)));
    std::fs::write(set_path(&fx), edited).unwrap();
    // The owner follows the advice and reindexes; it cannot succeed.
    assert!(Cli::new(&fx, t(5, 9))
        .run(&["reindex", "--workspace", WS])
        .is_err());
    let (code, findings, next_action) = doctor_full(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings:?}");
    assert!(
        findings
            .iter()
            .any(|f| f.contains("set digest differs from the head")),
        "{findings:?}"
    );
    assert_eq!(next_action, HEAD_ACTION, "{findings:?}");
}

#[test]
fn doctor_next_action_names_head_findings_when_the_set_is_deleted() {
    let (fx, _) = revoked_fixture("doctor-set-deleted");
    Cli::new(&fx, t(5, 9))
        .run(&["reindex", "--workspace", WS])
        .unwrap();
    std::fs::remove_file(set_path(&fx)).unwrap();
    let (code, findings, next_action) = doctor_full(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings:?}");
    assert!(
        findings
            .iter()
            .any(|f| f.contains("head counter 1 > 0 without a set")),
        "{findings:?}"
    );
    assert_eq!(next_action, HEAD_ACTION, "{findings:?}");
}

#[test]
fn doctor_next_action_names_head_findings_for_approved_in_set_after_reindex() {
    let fx = fixture("doctor-approved-in-set-reindex");
    approve_new(&fx, A, "Refund policy");
    let approved_bytes = std::fs::read(claim_path(&fx, A)).unwrap();
    Cli::new(&fx, t(4, 9)).revoke(A).unwrap();
    std::fs::write(claim_path(&fx, A), &approved_bytes).unwrap();
    let _ = Cli::new(&fx, t(5, 9)).run(&["reindex", "--workspace", WS]);
    let (code, findings, next_action) = doctor_full(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings:?}");
    assert!(
        findings
            .iter()
            .any(|f| f.contains(&format!("zbrain claim revoke --workspace {WS} {A}"))),
        "{findings:?}"
    );
    assert_eq!(next_action, HEAD_ACTION, "{findings:?}");
}

#[test]
fn recover_resign_failure_leaves_a_valid_head() {
    let (fx, _) = revoked_fixture("recover-resign-fails");
    approve_new(&fx, B, "Shipping policy");
    let old_key = head_field(&fx, WS, "key_id");
    let digest = head_field(&fx, WS, "set_digest");
    lose_private_key(&fx);
    let dir = head_dir(&fx);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let err = recover(&fx, t(6, 9)).unwrap_err().to_string();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        err.contains("still verifies under the retired key"),
        "{err}"
    );
    assert!(err.contains("next revoke or supersede"), "{err}");
    assert!(!err.contains("zbrain doctor"), "{err}");
    // The key committed; the head is untouched and still trusted.
    assert_eq!(head_field(&fx, WS, "key_id"), old_key);
    assert_eq!(head_field(&fx, WS, "set_digest"), digest);
    let (_, findings) = doctor(&fx, t(6, 10));
    assert!(!findings.contains("termination head"), "{findings}");
    // The next lifecycle command signs a new head with the new key.
    Cli::new(&fx, t(6, 11)).revoke(B).unwrap();
    assert_eq!(head_counter(&fx), 2);
    assert_ne!(head_field(&fx, WS, "key_id"), old_key);
}

#[test]
fn doctor_next_action_names_head_findings_for_unseeded_on_a_fresh_index() {
    let fx = unseeded_fixture("doctor-unseeded-fresh");
    Cli::new(&fx, t(5, 9))
        .run(&["reindex", "--workspace", WS])
        .unwrap();
    let (code, findings, next_action) = doctor_full(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings:?}");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("is not seeded"), "{findings:?}");
    assert_eq!(next_action, HEAD_ACTION, "{findings:?}");
}

#[test]
fn doctor_next_action_names_the_key_when_it_is_unusable() {
    let (fx, _) = revoked_fixture("doctor-loose-key");
    Cli::new(&fx, t(5, 9))
        .run(&["reindex", "--workspace", WS])
        .unwrap();
    std::fs::set_permissions(&fx.paths.key_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (code, findings, next_action) = doctor_full(&fx, t(5, 9));
    std::fs::set_permissions(&fx.paths.key_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(code, 2, "{findings:?}");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(
        findings[0].starts_with("approval signing key unavailable"),
        "{findings:?}"
    );
    assert_eq!(
        next_action, "fix the approval signing key finding, then zbrain reindex",
        "{findings:?}"
    );
}

#[test]
fn doctor_next_action_names_the_key_when_it_is_missing() {
    let (fx, _) = revoked_fixture("doctor-missing-key");
    Cli::new(&fx, t(5, 9))
        .run(&["reindex", "--workspace", WS])
        .unwrap();
    std::fs::remove_dir_all(&fx.paths.key_dir).unwrap();
    let (code, findings, next_action) = doctor_full(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings:?}");
    assert!(
        findings[0].starts_with("approval signing key unavailable"),
        "{findings:?}"
    );
    assert_eq!(
        next_action, "fix the approval signing key finding, then zbrain reindex",
        "{findings:?}"
    );
}

#[test]
fn doctor_next_action_keeps_reindex_for_unseeded_on_a_stale_index() {
    let fx = unseeded_fixture("doctor-unseeded-stale");
    Cli::new(&fx, t(5, 9))
        .run(&["reindex", "--workspace", WS])
        .unwrap();
    approve_new(&fx, A, "Refund policy");
    let (code, findings, next_action) = doctor_full(&fx, t(5, 9));
    assert_eq!(code, 2, "{findings:?}");
    assert!(
        findings.iter().any(|f| f.contains("is not seeded")),
        "{findings:?}"
    );
    assert_eq!(next_action, "zbrain reindex", "{findings:?}");
    let ontology = fx.paths.workspaces_dir.join(WS).join("ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    std::fs::write(
        ontology.join("subjects.yaml"),
        "version: 1\nsubjects:\n  alpha:\n    kind: system\n",
    )
    .unwrap();
    Cli::new(&fx, t(5, 10))
        .run(&["reindex", "--workspace", WS])
        .unwrap();
    let (_, findings, next_action) = doctor_full(&fx, t(5, 10));
    assert_eq!(next_action, HEAD_ACTION, "{findings:?}");
}
