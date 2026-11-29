//! `zbrain claim list` is a trust surface: it shows claims to a person, so it
//! reads through the same verified path `status` uses. A verified approved
//! claim prints as `id<TAB>tier<TAB>title`; every other claim carries a fourth
//! column that names why it is not trusted-approved (`draft`, `superseded`,
//! `revoked`, or `untrusted`). Each test drives the real binary.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{TimeZone, Utc};

use zbrain::assets::extract_bundled_assets;
use zbrain::claims::{
    claim_verification_digest, render_claim_markdown, Claim, ClaimTransition, CLAIM_BASIS_OWNER,
    CLAIM_STATUS_APPROVED, CLAIM_TRANSITION_APPROVE, OKF_CLAIM_TYPE,
};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::paths::{Options, Paths};
use zbrain::workspace::create_workspace;

const CONTROL_ID: &str = "clm_00000000000000000000000000000001";
const TAMPERED_ID: &str = "clm_00000000000000000000000000000002";
const UNSIGNED_ID: &str = "clm_00000000000000000000000000000003";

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
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "zbrain-claim-list-{}-{}-{name}",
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
    create_workspace(
        &paths,
        "research",
        &FixedClock::new(Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap()),
    )
    .unwrap();
    zbrain::signing::KeyStore::init(&paths, Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap())
        .unwrap();
    Fixture { dir, paths }
}

fn approved_claim(id: &str, title: &str, body: &str) -> Claim {
    Claim {
        claim_type: OKF_CLAIM_TYPE.into(),
        id: id.into(),
        tier: "projects".into(),
        status: CLAIM_STATUS_APPROVED.into(),
        title: title.into(),
        basis: CLAIM_BASIS_OWNER.into(),
        created_at: "2026-08-01T09:00:00Z".into(),
        created_by: "owner".into(),
        verified_at: "2026-08-01T09:00:00Z".into(),
        verified_by: "owner".into(),
        transitions: vec![ClaimTransition {
            kind: CLAIM_TRANSITION_APPROVE.into(),
            at: "2026-08-01T09:00:00Z".into(),
            by: "owner".into(),
            ..ClaimTransition::default()
        }],
        body: body.into(),
        ..Claim::default()
    }
}

fn claim_path(fx: &Fixture, id: &str) -> PathBuf {
    fx.paths
        .workspaces_dir
        .join("research/wiki/projects")
        .join(format!("{id}.md"))
}

/// Writes an approved claim with its digest, signed by the owner key when
/// `sign` is true.
fn write_approved(fx: &Fixture, mut claim: Claim, sign: bool) {
    claim.verified_digest = claim_verification_digest(&claim).unwrap();
    if sign {
        let keys = zbrain::signing::KeyStore::open(&fx.paths).unwrap();
        zbrain::signing::sign_claim(&mut claim, "research", &keys).unwrap();
    }
    let rendered = render_claim_markdown(&claim).unwrap();
    let dir = fx.paths.workspaces_dir.join("research/wiki/projects");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(claim_path(fx, &claim.id), rendered).unwrap();
}

fn tamper_body(fx: &Fixture, id: &str, from: &str, to: &str) {
    let path = claim_path(fx, id);
    let contents = std::fs::read_to_string(&path).unwrap();
    assert!(contents.contains(from), "tamper target {from:?} missing");
    std::fs::write(&path, contents.replace(from, to)).unwrap();
}

fn zbrain(fx: &Fixture, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_zbrain"))
        .env("ZBRAIN_HOME", &fx.paths.runtime_dir)
        .env("XDG_CONFIG_HOME", fx.paths.key_dir.parent().unwrap())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn draft(fx: &Fixture, tier: &str, title: &str) -> String {
    let out = zbrain(
        fx,
        &[
            "claim",
            "draft",
            "--tier",
            tier,
            "--title",
            title,
            "--basis",
            "owner",
            "--workspace",
            "research",
        ],
        "A draft body.\n",
    );
    assert!(out.status.success(), "claim draft failed: {}", stderr(&out));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = value["id"]
        .as_str()
        .or_else(|| value["claim"]["id"].as_str())
        .unwrap_or_else(|| panic!("claim draft output has no id: {value}"))
        .to_string();
    assert!(id.starts_with("clm_"), "draft id: {id}");
    id
}

#[test]
fn empty_workspace_prints_nothing_and_exits_zero() {
    let fx = fixture("empty");
    let out = zbrain(&fx, &["claim", "list", "--workspace", "research"], "");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "", "empty workspace must print nothing");
}

#[test]
fn default_workspace_is_used_without_flag() {
    let fx = fixture("default");
    write_approved(
        &fx,
        approved_claim(CONTROL_ID, "Control claim", "Control body.\n"),
        true,
    );
    let out = zbrain(&fx, &["claim", "list"], "");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), format!("{CONTROL_ID}\tprojects\tControl claim\n"));
}

#[test]
fn verified_approved_claim_prints_three_columns() {
    let fx = fixture("verified");
    write_approved(
        &fx,
        approved_claim(CONTROL_ID, "Control claim", "Control body.\n"),
        true,
    );
    let out = zbrain(&fx, &["claim", "list", "--workspace", "research"], "");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), format!("{CONTROL_ID}\tprojects\tControl claim\n"));
}

#[test]
fn untrusted_and_draft_claims_are_marked_not_dropped() {
    let fx = fixture("mixed");
    write_approved(
        &fx,
        approved_claim(CONTROL_ID, "Control claim", "Control body.\n"),
        true,
    );
    write_approved(
        &fx,
        approved_claim(TAMPERED_ID, "Tampered claim", "Original approved text.\n"),
        true,
    );
    tamper_body(&fx, TAMPERED_ID, "Original approved text.", "Injected text.");
    write_approved(
        &fx,
        approved_claim(UNSIGNED_ID, "Unsigned claim", "Unsigned body.\n"),
        false,
    );
    let draft_id = draft(&fx, "decisions", "Draft claim");

    let out = zbrain(&fx, &["claim", "list", "--workspace", "research"], "");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    // Ordered by wiki-relative path: decisions/ sorts before projects/.
    let expected = format!(
        "{draft_id}\tdecisions\tDraft claim\tdraft\n\
         {CONTROL_ID}\tprojects\tControl claim\n\
         {TAMPERED_ID}\tprojects\tTampered claim\tuntrusted\n\
         {UNSIGNED_ID}\tprojects\tUnsigned claim\tuntrusted\n"
    );
    assert_eq!(stdout(&out), expected);
}

#[test]
fn unknown_flag_is_a_usage_error() {
    let fx = fixture("badflag");
    let out = zbrain(&fx, &["claim", "list", "--bogus", "x"], "");
    assert_eq!(out.status.code(), Some(2), "stderr: {}", stderr(&out));
    assert!(
        stderr(&out).contains("unknown flag: --bogus"),
        "stderr: {}",
        stderr(&out)
    );
    assert_eq!(stdout(&out), "");
}

#[test]
fn workspace_flag_without_value_is_a_usage_error() {
    let fx = fixture("novalue");
    let out = zbrain(&fx, &["claim", "list", "--workspace"], "");
    assert_eq!(out.status.code(), Some(2), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "");
}

#[test]
fn positional_argument_is_a_usage_error() {
    let fx = fixture("positional");
    let out = zbrain(&fx, &["claim", "list", "extra"], "");
    assert_eq!(out.status.code(), Some(2), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "");
}

#[test]
fn invalid_workspace_name_exits_like_status() {
    let fx = fixture("badname");
    let status = zbrain(&fx, &["status", "--workspace", "Bad_Name"], "");
    let list = zbrain(&fx, &["claim", "list", "--workspace", "Bad_Name"], "");
    assert_ne!(list.status.code(), Some(0));
    assert_eq!(
        list.status.code(),
        status.status.code(),
        "claim list stderr: {}",
        stderr(&list)
    );
    assert!(
        !stderr(&list).contains("unknown claim subcommand"),
        "stderr: {}",
        stderr(&list)
    );
    assert_eq!(stdout(&list), "");
}

#[test]
fn claim_list_has_its_own_help() {
    let fx = fixture("help");
    let out = zbrain(&fx, &["claim", "list", "--help"], "");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert!(
        stdout(&out).starts_with("Usage: zbrain claim list [--workspace <name>]\n"),
        "help: {}",
        stdout(&out)
    );
}

#[test]
fn claim_list_is_documented_in_top_level_and_claim_help() {
    let fx = fixture("docs");
    let top = zbrain(&fx, &["--help"], "");
    assert!(top.status.success());
    assert!(
        stdout(&top).contains("\n  claim list [--workspace <name>]\n"),
        "top-level help: {}",
        stdout(&top)
    );
    let claim = zbrain(&fx, &["claim", "--help"], "");
    assert!(claim.status.success());
    assert!(
        stdout(&claim).contains("\n  zbrain claim list [--workspace <name>]\n"),
        "claim help: {}",
        stdout(&claim)
    );
}
