//! Naive repros for audit findings F1 and F2 (plan termination-head, T1).
//!
//! Threat: a writer can edit files under `ZBRAIN_HOME` but holds no owner key.
//! A claim is approved and then terminated through the real lifecycle API
//! (revoke, or approval of a successor that supersedes it). The writer then
//! edits the terminated claim's canonical file:
//!
//! - F1 moves the terminal transition's `at` one year into the future, so an
//!   `--as-of now` query relabels the claim as approved.
//! - F2 deletes the terminal transition and sets `status: approved`, so the
//!   claim is approved again.
//!
//! The assertions only read observable output. A reindex error, a fail-closed
//! query error, `gap` or `blocked` all count as secure; returning the
//! terminated claim in a `ready` answer does not.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{DateTime, Duration, TimeZone, Utc};

use zbrain::assets::extract_bundled_assets;
use zbrain::claims::{
    parse_claim_markdown, render_claim_markdown, Claim, ClaimStore, CLAIM_BASIS_OWNER,
    CLAIM_STATUS_APPROVED, CLAIM_STATUS_DRAFT, CLAIM_STATUS_REVOKED, CLAIM_STATUS_SUPERSEDED,
    OKF_CLAIM_TYPE,
};
use zbrain::clock::{rfc3339, FixedClock};
use zbrain::config::ensure_config;
use zbrain::index::IndexStore;
use zbrain::mcp::transport::MemoryTransport;
use zbrain::mcp::{McpOptions, Server, ZbrainRegistry};
use zbrain::paths::{Options, Paths};
use zbrain::query::{trusted_query, TrustedQueryOptions, QUERY_STATUS_READY};
use zbrain::workspace::create_workspace;

const OLD_ID: &str = "clm_0000000000000000000000000000e001";
const NEW_ID: &str = "clm_0000000000000000000000000000e002";
const OLD_BODY: &str = "termination marker refunds need no receipt
";
const NEW_BODY: &str = "replacement wording about returns policy
";
const QUERY: &str = "termination marker";

struct Fixture {
    dir: PathBuf,
    paths: Paths,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Temp ZBRAIN_HOME with the key dir outside it. The owner key is created
/// before the workspace, as later phases require.
fn fixture(name: &str) -> Fixture {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "zbrain-termination-head-{}-{}-{name}",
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
    zbrain::signing::KeyStore::init(&paths, t0).unwrap();
    create_workspace(&paths, "research", &FixedClock::new(t0)).unwrap();
    Fixture { dir, paths }
}

fn approved_at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 5, 10, 0, 0).unwrap()
}

fn terminated_at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 20, 10, 0, 0).unwrap()
}

fn store_at(paths: &Paths, at: DateTime<Utc>) -> ClaimStore {
    ClaimStore::with_clock(paths.clone(), Arc::new(FixedClock::new(at)))
}

fn draft(id: &str, title: &str, body: &str) -> Claim {
    Claim {
        claim_type: OKF_CLAIM_TYPE.into(),
        id: id.into(),
        tier: "projects".into(),
        status: CLAIM_STATUS_DRAFT.into(),
        title: title.into(),
        basis: CLAIM_BASIS_OWNER.into(),
        created_at: rfc3339(approved_at()),
        created_by: "owner".into(),
        body: body.into(),
        ..Claim::default()
    }
}

fn claim_path(paths: &Paths, id: &str) -> PathBuf {
    paths
        .workspaces_dir
        .join("research/wiki/projects")
        .join(format!("{id}.md"))
}

fn read_claim(paths: &Paths, id: &str) -> Claim {
    let bytes = std::fs::read(claim_path(paths, id)).unwrap();
    parse_claim_markdown("projects", &format!("projects/{id}.md"), &bytes).unwrap()
}

/// Approves OLD_ID, then revokes it through the lifecycle API.
fn approve_then_revoke(paths: &Paths) {
    store_at(paths, approved_at())
        .write_draft("research", draft(OLD_ID, "Refund policy", OLD_BODY))
        .unwrap();
    store_at(paths, approved_at())
        .approve("research", OLD_ID)
        .unwrap();
    store_at(paths, terminated_at())
        .revoke("research", OLD_ID, "owner withdrew claim")
        .unwrap();
    assert_eq!(read_claim(paths, OLD_ID).status, CLAIM_STATUS_REVOKED);
}

/// Approves OLD_ID, then approves NEW_ID which supersedes it.
fn approve_then_supersede(paths: &Paths) {
    store_at(paths, approved_at())
        .write_draft("research", draft(OLD_ID, "Refund policy", OLD_BODY))
        .unwrap();
    store_at(paths, approved_at())
        .approve("research", OLD_ID)
        .unwrap();
    store_at(paths, terminated_at())
        .write_superseding_draft(
            "research",
            OLD_ID,
            draft(NEW_ID, "Returns policy", NEW_BODY),
        )
        .unwrap();
    store_at(paths, terminated_at())
        .approve("research", NEW_ID)
        .unwrap();
    assert_eq!(read_claim(paths, OLD_ID).status, CLAIM_STATUS_SUPERSEDED);
    assert_eq!(read_claim(paths, NEW_ID).status, CLAIM_STATUS_APPROVED);
}

/// Writes a tampered claim file back without any key.
fn write_tampered(paths: &Paths, claim: &Claim) {
    let path = claim_path(paths, &claim.id);
    let before = std::fs::read(&path).unwrap();
    let after = render_claim_markdown(claim).unwrap();
    assert_ne!(before, after, "tamper did not change the canonical file");
    std::fs::write(&path, after).unwrap();
}

/// F1: the terminal transition's `at` moves one year into the future.
fn tamper_future_at(paths: &Paths) -> DateTime<Utc> {
    let mut claim = read_claim(paths, OLD_ID);
    let forged = Utc::now() + Duration::days(365);
    let last = claim
        .transitions
        .last_mut()
        .expect("terminated claim has a terminal transition");
    assert_eq!(last.at, rfc3339(terminated_at()));
    last.at = rfc3339(forged);
    write_tampered(paths, &claim);
    forged
}

/// F2: the terminal transition is deleted and the status set back to approved.
fn tamper_resurrect(paths: &Paths) {
    let mut claim = read_claim(paths, OLD_ID);
    let removed = claim
        .transitions
        .pop()
        .expect("terminated claim has a terminal transition");
    assert_eq!(removed.at, rfc3339(terminated_at()));
    claim.status = CLAIM_STATUS_APPROVED.into();
    write_tampered(paths, &claim);
    let reread = read_claim(paths, OLD_ID);
    assert_eq!(reread.status, CLAIM_STATUS_APPROVED);
    assert!(reread
        .transitions
        .iter()
        .all(|transition| transition.at != rfc3339(terminated_at())));
}

/// Reindex may fail: a rejection is a secure outcome, so it is only reported.
fn reindex(paths: &Paths) -> String {
    match IndexStore::new(paths.clone()).rebuild("research") {
        Ok(summary) => format!(
            "rebuild_state={} invalid={:?}",
            summary.rebuild_state, summary.invalid_claims
        ),
        Err(error) => format!("reindex error: {error}"),
    }
}

/// Lexical `ask`; returns the claim ids of a `ready` answer, or `None` for any
/// fail-closed outcome (error, gap, blocked), plus the raw outcome text.
fn ask(paths: &Paths, as_of: &str) -> (Option<Vec<String>>, String) {
    let response = trusted_query(
        paths,
        TrustedQueryOptions {
            query: QUERY.into(),
            as_of: as_of.into(),
            limit: 10,
            ..TrustedQueryOptions::default()
        },
    );
    match response {
        Err(error) => (None, format!("ask error: {error}")),
        Ok(response) => {
            let text = format!("{response:?}");
            if response.status != QUERY_STATUS_READY {
                return (None, text);
            }
            let ids = response
                .claims
                .unwrap_or_default()
                .into_iter()
                .map(|claim| claim.id)
                .collect();
            (Some(ids), text)
        }
    }
}

/// Drives `memory_ask` through the real MCP server; same contract as `ask`.
fn mcp_ask(paths: &Paths, as_of: &str) -> (Option<Vec<String>>, String) {
    let call = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{{\"name\":\"memory_ask\",\"arguments\":{{\"workspace\":\"research\",\"query\":{QUERY:?},\"as_of\":{as_of:?}}}}}}}"
    );
    let requests = format!(
        "{}\n{}\n{}\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"zbrain-termination-head","version":"0"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        call,
    );
    let registry = ZbrainRegistry::new(paths.clone(), Box::new(FixedClock::new(Utc::now())));
    let options = McpOptions {
        version: "termination-head".to_string(),
        ..Default::default()
    };
    let mut server = Server::new(registry, options);
    let mut transport = MemoryTransport::with_requests(requests.into_bytes());
    server.run(&mut transport).unwrap();
    let frames: Vec<String> = String::from_utf8(transport.into_writer())
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert!(frames.len() >= 2, "frames = {frames:?}");
    let response: serde_json::Value = serde_json::from_str(&frames[1]).unwrap();
    let text = response.to_string();
    let result = &response["result"];
    if response.get("error").is_some() || result["isError"].as_bool().unwrap_or(false) {
        return (None, text);
    }
    let Some(body) = result["content"][0]["text"].as_str() else {
        return (None, text);
    };
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    if body["status"] != QUERY_STATUS_READY {
        return (None, text);
    }
    let ids = body["claims"]
        .as_array()
        .map(|claims| {
            claims
                .iter()
                .filter_map(|claim| claim["id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    (Some(ids), text)
}

fn assert_not_trusted(finding: &str, reindex: &str, outcome: (Option<Vec<String>>, String)) {
    let (ready_ids, text) = outcome;
    if let Some(ids) = ready_ids {
        assert!(
            !ids.iter().any(|id| id == OLD_ID),
            "SECURITY {finding}: terminated claim {OLD_ID} returned as trusted after tamper; {reindex}; response: {text}"
        );
    }
}

#[test]
fn f1_revoke_future_at() {
    let fx = fixture("f1-revoke");
    approve_then_revoke(&fx.paths);
    tamper_future_at(&fx.paths);
    let reindex = reindex(&fx.paths);
    let outcome = ask(&fx.paths, &rfc3339(Utc::now()));
    assert_not_trusted("F1 revoke", &reindex, outcome);
}

#[test]
fn f1_supersede_future_at() {
    let fx = fixture("f1-supersede");
    approve_then_supersede(&fx.paths);
    tamper_future_at(&fx.paths);
    let reindex = reindex(&fx.paths);
    let outcome = ask(&fx.paths, &rfc3339(Utc::now()));
    assert_not_trusted("F1 supersede", &reindex, outcome);
}

#[test]
fn f1_mcp_as_of() {
    let fx = fixture("f1-mcp");
    approve_then_revoke(&fx.paths);
    tamper_future_at(&fx.paths);
    let reindex = reindex(&fx.paths);
    let outcome = mcp_ask(&fx.paths, &rfc3339(Utc::now()));
    assert_not_trusted("F1 MCP as_of", &reindex, outcome);
}

#[test]
fn f2_revoke_resurrect() {
    let fx = fixture("f2-revoke");
    approve_then_revoke(&fx.paths);
    tamper_resurrect(&fx.paths);
    let reindex = reindex(&fx.paths);
    let outcome = ask(&fx.paths, "");
    assert_not_trusted("F2 revoke", &reindex, outcome);
}

#[test]
fn f2_supersede_resurrect() {
    let fx = fixture("f2-supersede");
    approve_then_supersede(&fx.paths);
    tamper_resurrect(&fx.paths);
    let reindex = reindex(&fx.paths);
    let outcome = ask(&fx.paths, "");
    assert_not_trusted("F2 supersede", &reindex, outcome);
}
