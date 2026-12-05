//! Gap ledger (plan R11): every `ask` that returns `gap` appends exactly one
//! JSON line (query, time, workspace — nothing else) to a 0600 file in the
//! workspace control directory. `ready`/`blocked` append nothing, a failed
//! ledger write never changes the ask result, and `memory_status` reports the
//! ledger count. Covers both CLI `ask` and MCP `memory_ask`.

use std::cell::RefCell;
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};

use zbrain::assets::extract_bundled_assets;
use zbrain::claims::{
    Claim, ClaimStore, CLAIM_BASIS_OWNER, CLAIM_STATUS_APPROVED, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE,
};
use zbrain::cli::{App, PromptSource};
use zbrain::clock::{rfc3339, FixedClock};
use zbrain::config::ensure_config;
use zbrain::index::{IndexStore, REBUILD_STATUS_CLEAN};
use zbrain::mcp::{ToolRegistry, ZbrainRegistry};
use zbrain::paths::{Options, Paths};
use zbrain::query::{QUERY_STATUS_BLOCKED, QUERY_STATUS_GAP, QUERY_STATUS_READY};
use zbrain::workspace::create_workspace;

const READY_ID: &str = "clm_000000000000000000000000000000e1";
const BLOCK_A_ID: &str = "clm_000000000000000000000000000000e2";
const BLOCK_B_ID: &str = "clm_000000000000000000000000000000e3";
const READY_QUERY: &str = "oncall rotation";
const BLOCKED_QUERY: &str = "pager escalation";
const GAP_QUERY: &str = "quantum teleport budget";

struct Fixture {
    dir: PathBuf,
    paths: Paths,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn ledger_path(&self) -> PathBuf {
        self.paths
            .workspaces_dir
            .join("research")
            .join(".zbrain")
            .join("gap-ledger.jsonl")
    }

    fn ledger_lines(&self) -> Vec<String> {
        match std::fs::read_to_string(self.ledger_path()) {
            Ok(text) => text.lines().map(str::to_string).collect(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => panic!("read ledger: {err}"),
        }
    }
}

fn store_at(paths: &Paths, at: DateTime<Utc>) -> ClaimStore {
    ClaimStore::with_clock(paths.clone(), Arc::new(FixedClock::new(at)))
}

fn approved_claim(paths: &Paths, id: &str, title: &str, body: &str, conflicts_with: Vec<String>) {
    let at = Utc.with_ymd_and_hms(2026, 8, 5, 10, 0, 0).unwrap();
    let claim = Claim {
        claim_type: OKF_CLAIM_TYPE.into(),
        id: id.into(),
        tier: "projects".into(),
        status: CLAIM_STATUS_DRAFT.into(),
        title: title.into(),
        basis: CLAIM_BASIS_OWNER.into(),
        created_at: rfc3339(at),
        created_by: "owner".into(),
        conflicts_with,
        body: body.into(),
        ..Claim::default()
    };
    store_at(paths, at).write_draft("research", claim).unwrap();
    let approved = store_at(paths, at).approve("research", id).unwrap();
    assert_eq!(approved.status, CLAIM_STATUS_APPROVED);
}

/// One workspace with a ready answer ("oncall rotation"), a blocked answer
/// ("pager escalation": two approved claims in declared conflict) and no
/// answer for anything else.
fn fixture(name: &str) -> Fixture {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "zbrain-gap-ledger-{}-{}-{name}",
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
    let t0 = Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap();
    create_workspace(&paths, "research", &FixedClock::new(t0)).unwrap();
    zbrain::signing::KeyStore::init(&paths, t0).unwrap();

    approved_claim(
        &paths,
        READY_ID,
        "On-call",
        "oncall rotation bob\n",
        Vec::new(),
    );
    approved_claim(
        &paths,
        BLOCK_B_ID,
        "Pager B",
        "pager escalation carol\n",
        Vec::new(),
    );
    approved_claim(
        &paths,
        BLOCK_A_ID,
        "Pager A",
        "pager escalation dave\n",
        vec![BLOCK_B_ID.to_string()],
    );
    let summary = IndexStore::new(paths.clone()).rebuild("research").unwrap();
    assert_eq!(
        summary.rebuild_state, REBUILD_STATUS_CLEAN,
        "invalid={:?}",
        summary.invalid_claims
    );
    Fixture { dir, paths }
}

#[derive(Clone, Default)]
struct SharedOut(Rc<RefCell<Vec<u8>>>);

impl std::io::Write for SharedOut {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Runs CLI `ask` in-process and returns its raw stdout.
fn cli_ask(fx: &Fixture, query: &str) -> String {
    cli_run(fx, &["ask", "--workspace", "research", query])
}

/// Runs one CLI command in-process and returns its raw stdout.
fn cli_run(fx: &Fixture, args: &[&str]) -> String {
    let out = SharedOut::default();
    let mut app = App {
        stdout: Box::new(out.clone()),
        stderr: Box::new(SharedOut::default()),
        stdin: Box::new(Cursor::new(Vec::new())),
        paths: fx.paths.clone(),
        prompt: PromptSource::Scripted(Vec::new()),
        clock: Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 9, 1, 9, 0, 0).unwrap(),
        )),
    };
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    app.run(&argv)
        .unwrap_or_else(|err| panic!("{args:?} failed: {err}"));
    let raw = String::from_utf8(out.0.borrow().clone()).unwrap();
    raw
}

fn status_of(raw: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(raw.trim()).unwrap();
    value["status"].as_str().unwrap_or_default().to_string()
}

fn registry(fx: &Fixture) -> ZbrainRegistry {
    ZbrainRegistry::new(
        fx.paths.clone(),
        Box::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 9, 1, 9, 0, 0).unwrap(),
        )),
    )
}

/// Calls one MCP tool and returns its result text.
fn mcp_tool(fx: &Fixture, tool: &str, arguments: serde_json::Value) -> String {
    let result = registry(fx).call_tool(tool, Some(&arguments)).unwrap();
    assert!(!result.is_error, "{tool} failed: {:?}", result.content);
    result.content[0].text.clone()
}

fn mcp_ask(fx: &Fixture, query: &str) -> String {
    mcp_tool(
        fx,
        "memory_ask",
        serde_json::json!({ "query": query, "workspace": "research" }),
    )
}

/// Asserts one ledger line holds exactly {query, at, workspace}.
fn assert_ledger_entry(line: &str, query: &str) {
    let value: serde_json::Value = serde_json::from_str(line)
        .unwrap_or_else(|err| panic!("ledger line is not JSON ({err}): {line:?}"));
    let object = value.as_object().expect("ledger line is a JSON object");
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, vec!["at", "query", "workspace"], "line: {line}");
    assert_eq!(object["query"], query);
    assert_eq!(object["workspace"], "research");
    let at = object["at"].as_str().expect("at is a string");
    DateTime::parse_from_rfc3339(at).unwrap_or_else(|err| panic!("at {at:?}: {err}"));
    assert!(!line.contains("clm_"), "ledger stored a claim id: {line}");
}

#[test]
fn cli_gap_ask_appends_one_line_with_mode_0600() {
    let fx = fixture("cli-gap");
    let raw = cli_ask(&fx, GAP_QUERY);
    assert_eq!(status_of(&raw), QUERY_STATUS_GAP);

    let lines = fx.ledger_lines();
    assert_eq!(lines.len(), 1, "ledger lines: {lines:?}");
    assert_ledger_entry(&lines[0], GAP_QUERY);
    let mode = std::fs::metadata(fx.ledger_path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "ledger mode {mode:o}");
}

#[test]
fn mcp_gap_ask_appends_one_line_even_for_multiline_query() {
    let fx = fixture("mcp-gap");
    let query = "quantum teleport\nbudget";
    let text = mcp_ask(&fx, query);
    assert_eq!(status_of(&text), QUERY_STATUS_GAP);

    let lines = fx.ledger_lines();
    assert_eq!(lines.len(), 1, "ledger lines: {lines:?}");
    assert_ledger_entry(&lines[0], query);
    let mode = std::fs::metadata(fx.ledger_path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "ledger mode {mode:o}");
}

#[test]
fn ready_and_blocked_asks_append_nothing() {
    let fx = fixture("ready-blocked");
    // Positive control: a gap ask writes the first line.
    assert_eq!(status_of(&cli_ask(&fx, GAP_QUERY)), QUERY_STATUS_GAP);
    assert_eq!(fx.ledger_lines().len(), 1);

    assert_eq!(status_of(&cli_ask(&fx, READY_QUERY)), QUERY_STATUS_READY);
    assert_eq!(status_of(&mcp_ask(&fx, READY_QUERY)), QUERY_STATUS_READY);
    assert_eq!(
        status_of(&cli_ask(&fx, BLOCKED_QUERY)),
        QUERY_STATUS_BLOCKED
    );
    assert_eq!(
        status_of(&mcp_ask(&fx, BLOCKED_QUERY)),
        QUERY_STATUS_BLOCKED
    );

    let lines = fx.ledger_lines();
    assert_eq!(lines.len(), 1, "ready/blocked appended: {lines:?}");
    assert_ledger_entry(&lines[0], GAP_QUERY);
}

#[test]
fn unwritable_ledger_leaves_ask_json_byte_identical() {
    let fx = fixture("unwritable");
    let cli_before = cli_ask(&fx, GAP_QUERY);
    let mcp_before = mcp_ask(&fx, GAP_QUERY);
    // Positive control: the ledger is live before it is broken.
    assert_eq!(fx.ledger_lines().len(), 2);

    // A directory where the ledger file should be.
    let ledger = fx.ledger_path();
    std::fs::rename(&ledger, fx.dir.join("ledger-aside.jsonl")).unwrap();
    std::fs::create_dir(&ledger).unwrap();

    let cli_after = cli_ask(&fx, GAP_QUERY);
    let mcp_after = mcp_ask(&fx, GAP_QUERY);
    assert_eq!(cli_after, cli_before, "CLI ask changed by ledger failure");
    assert_eq!(mcp_after, mcp_before, "MCP ask changed by ledger failure");
    assert!(std::fs::metadata(&ledger).unwrap().is_dir());
}

#[test]
fn symlinked_ledger_is_not_followed_and_ask_is_unchanged() {
    let fx = fixture("symlink");
    let before = cli_ask(&fx, GAP_QUERY);
    // Positive control: the ledger is live before it is replaced.
    assert_eq!(fx.ledger_lines().len(), 1);

    let ledger = fx.ledger_path();
    std::fs::rename(&ledger, fx.dir.join("ledger-aside.jsonl")).unwrap();
    let outside = fx.dir.join("outside.jsonl");
    std::fs::write(&outside, b"").unwrap();
    std::os::unix::fs::symlink(&outside, &ledger).unwrap();

    let after = cli_ask(&fx, GAP_QUERY);
    assert_eq!(after, before, "ask changed by symlinked ledger");
    assert_eq!(
        std::fs::read(&outside).unwrap(),
        b"",
        "ledger followed a symlink"
    );
}

#[test]
fn memory_status_reports_gap_ledger_count() {
    let fx = fixture("status");
    let status = |fx: &Fixture| -> serde_json::Value {
        let text = mcp_tool(
            fx,
            "memory_status",
            serde_json::json!({ "workspace": "research" }),
        );
        serde_json::from_str(&text).unwrap()
    };
    assert_eq!(status(&fx)["gap_ledger_count"], 0, "{}", status(&fx));

    cli_ask(&fx, GAP_QUERY);
    mcp_ask(&fx, "another missing topic");
    cli_ask(&fx, READY_QUERY);
    assert_eq!(status(&fx)["gap_ledger_count"], 2, "{}", status(&fx));
}

#[test]
fn cli_status_reports_gap_ledger_count_last() {
    let fx = fixture("cli-status");
    let status = |fx: &Fixture| -> serde_json::Value {
        serde_json::from_str(&cli_run(fx, &["status", "--workspace", "research"])).unwrap()
    };
    assert_eq!(status(&fx)["gap_ledger_count"], 0);

    cli_ask(&fx, GAP_QUERY);
    cli_ask(&fx, READY_QUERY);
    let raw = cli_run(&fx, &["status", "--workspace", "research"]);
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value["gap_ledger_count"], 1, "{raw}");
    let last_key = raw.trim_end().trim_end_matches('}').trim_end();
    assert!(last_key.ends_with("\"gap_ledger_count\": 1"), "{raw}");
}
