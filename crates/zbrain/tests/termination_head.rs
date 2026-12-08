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
    parse_claim_markdown, render_claim_markdown, Claim, ClaimStore, ClaimTransition,
    CLAIM_BASIS_DERIVED, CLAIM_BASIS_OWNER, CLAIM_STATUS_APPROVED, CLAIM_STATUS_DRAFT,
    CLAIM_STATUS_REVOKED, CLAIM_STATUS_SUPERSEDED, CLAIM_TRANSITION_REVOKE, OKF_CLAIM_TYPE,
};
use zbrain::clock::{rfc3339, FixedClock};
use zbrain::config::ensure_config;
use zbrain::index::{IndexStore, IndexSummary};
use zbrain::index_state::{REBUILD_STATUS_CLEAN, REBUILD_STATUS_REJECTED};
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

// ---------------------------------------------------------------------------
// T4: read-side closure of F1/F2. Helpers below take the workspace explicitly;
// the helpers above stay pinned to "research".
// ---------------------------------------------------------------------------

const MID_ID: &str = "clm_0000000000000000000000000000e003";
const MID_BODY: &str = "derived note leaning on the termination marker
";

fn workspace_root(paths: &Paths, workspace: &str) -> PathBuf {
    paths.workspaces_dir.join(workspace)
}

fn set_file(paths: &Paths, workspace: &str) -> PathBuf {
    zbrain::termination::set_path(&workspace_root(paths, workspace))
}

fn claim_path_in(paths: &Paths, workspace: &str, id: &str) -> PathBuf {
    workspace_root(paths, workspace)
        .join("wiki/projects")
        .join(format!("{id}.md"))
}

fn read_claim_in(paths: &Paths, workspace: &str, id: &str) -> Claim {
    let bytes = std::fs::read(claim_path_in(paths, workspace, id)).unwrap();
    parse_claim_markdown("projects", &format!("projects/{id}.md"), &bytes).unwrap()
}

fn write_claim_in(paths: &Paths, workspace: &str, claim: &Claim) {
    let path = claim_path_in(paths, workspace, &claim.id);
    let before = std::fs::read(&path).unwrap();
    let after = render_claim_markdown(claim).unwrap();
    assert_ne!(before, after, "edit did not change the canonical file");
    std::fs::write(&path, after).unwrap();
}

fn approve_then_revoke_in(paths: &Paths, workspace: &str) {
    store_at(paths, approved_at())
        .write_draft(workspace, draft(OLD_ID, "Refund policy", OLD_BODY))
        .unwrap();
    store_at(paths, approved_at())
        .approve(workspace, OLD_ID)
        .unwrap();
    store_at(paths, terminated_at())
        .revoke(workspace, OLD_ID, "owner withdrew claim")
        .unwrap();
    assert_eq!(
        read_claim_in(paths, workspace, OLD_ID).status,
        CLAIM_STATUS_REVOKED
    );
}

fn tamper_future_at_in(paths: &Paths, workspace: &str) {
    let mut claim = read_claim_in(paths, workspace, OLD_ID);
    let last = claim.transitions.last_mut().unwrap();
    assert_eq!(last.at, rfc3339(terminated_at()));
    last.at = rfc3339(Utc::now() + Duration::days(365));
    write_claim_in(paths, workspace, &claim);
}

/// Rebuild outcome: Ok(summary) only for a clean index, Err(text) for a
/// rejected summary or a rebuild error.
fn rebuild_in(paths: &Paths, workspace: &str) -> Result<IndexSummary, String> {
    match IndexStore::new(paths.clone()).rebuild(workspace) {
        Ok(summary) if summary.rebuild_state == REBUILD_STATUS_CLEAN => Ok(summary),
        Ok(summary) => Err(format!(
            "rebuild_state={} invalid={:?}",
            summary.rebuild_state, summary.invalid_claims
        )),
        Err(error) => Err(format!("reindex error: {error}")),
    }
}

fn rebuild_summary(paths: &Paths, workspace: &str) -> IndexSummary {
    IndexStore::new(paths.clone())
        .rebuild(workspace)
        .unwrap_or_else(|error| panic!("rebuild {workspace} errored: {error}"))
}

/// Lexical ask with an explicit workspace, query and includes. Ok carries the
/// response status and the returned claim ids; Err is a fail-closed error.
fn ask_in(
    paths: &Paths,
    workspace: &str,
    includes: &[&str],
    query: &str,
    as_of: &str,
) -> Result<(String, Vec<String>), String> {
    trusted_query(
        paths,
        TrustedQueryOptions {
            workspace: workspace.into(),
            includes: includes.iter().map(|name| name.to_string()).collect(),
            query: query.into(),
            as_of: as_of.into(),
            limit: 10,
            ..TrustedQueryOptions::default()
        },
    )
    .map(|response| {
        let ids = response
            .claims
            .unwrap_or_default()
            .into_iter()
            .map(|claim| claim.id)
            .collect();
        (response.status, ids)
    })
    .map_err(|error| format!("ask error: {error}"))
}

fn ready_with(outcome: &Result<(String, Vec<String>), String>, id: &str) -> bool {
    matches!(outcome, Ok((status, ids)) if status == QUERY_STATUS_READY && ids.iter().any(|got| got == id))
}

/// Rewrites the single set line with one field changed, keeping the rest of
/// the canonical bytes, so only that field differs.
fn edit_set_field(paths: &Paths, workspace: &str, field: &str, value: &str) {
    let path = set_file(paths, workspace);
    let before = std::fs::read_to_string(&path).unwrap();
    let line: serde_json::Value = serde_json::from_str(before.lines().next().unwrap()).unwrap();
    let old = line[field].as_str().unwrap().to_string();
    let after = before.replacen(
        &format!("\"{field}\":{}", serde_json::to_string(&old).unwrap()),
        &format!("\"{field}\":{}", serde_json::to_string(value).unwrap()),
        1,
    );
    assert_ne!(before, after, "set edit did not change the file");
    std::fs::write(&path, after).unwrap();
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Forges the index so every recorded trust input matches the files on disk
/// and OLD_ID is indexed as approved, without running reindex.
fn forge_index_approved(paths: &Paths, workspace: &str) {
    use std::os::unix::fs::MetadataExt;
    let root = workspace_root(paths, workspace);
    let db = IndexStore::new(paths.clone())
        .database_path(workspace)
        .unwrap();
    let conn = rusqlite::Connection::open(db).unwrap();
    let changed = conn
        .execute(
            "update claims set status = 'approved' where id = ?",
            [OLD_ID],
        )
        .unwrap();
    assert_eq!(changed, 1);
    let rows: Vec<(String, String)> = conn
        .prepare("select path, kind from trust_inputs order by path")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut entries = Vec::new();
    for (path, kind) in rows {
        let bytes = std::fs::read(root.join(&path)).unwrap();
        let info = std::fs::metadata(root.join(&path)).unwrap();
        let sha = sha256_hex(&bytes);
        conn.execute(
            "update trust_inputs set byte_length = ?, sha256 = ? where path = ?",
            rusqlite::params![bytes.len() as i64, &sha, &path],
        )
        .unwrap();
        conn.execute(
            "update trust_input_mtimes set modified_at = ?, change_token = ? where path = ?",
            rusqlite::params![
                info.mtime() * 1_000_000_000 + info.mtime_nsec(),
                info.ctime() * 1_000_000_000 + info.ctime_nsec(),
                path
            ],
        )
        .unwrap();
        // Field order matters for the digest: TrustInput serializes as
        // path, kind, byte_length, sha256 (json! would sort the keys).
        entries.push(zbrain::manifest::TrustInput {
            path,
            kind,
            byte_length: bytes.len() as i64,
            sha256: sha,
        });
    }
    let digest = sha256_hex(&serde_json::to_vec(&entries).unwrap());
    conn.execute("update rebuild_state set manifest_digest = ?", [digest])
        .unwrap();
}

#[test]
fn f1_with_set_edit() {
    let fx = fixture("f1-set-edit");
    approve_then_revoke(&fx.paths);
    rebuild_in(&fx.paths, "research").unwrap();
    tamper_future_at(&fx.paths);
    edit_set_field(
        &fx.paths,
        "research",
        "at",
        &rfc3339(Utc::now() + Duration::days(365)),
    );
    let before = std::fs::read(claim_path(&fx.paths, OLD_ID)).unwrap();
    let rebuilt = rebuild_in(&fx.paths, "research");
    assert!(rebuilt.is_err(), "edited set passed reindex: {rebuilt:?}");
    assert_eq!(
        before,
        std::fs::read(claim_path(&fx.paths, OLD_ID)).unwrap()
    );
    let outcome = ask_in(&fx.paths, "research", &[], QUERY, &rfc3339(Utc::now()));
    assert!(outcome.is_err(), "ask did not fail closed: {outcome:?}");
}

#[test]
fn f2_with_set_line_removed() {
    let fx = fixture("f2-set-line");
    approve_then_revoke(&fx.paths);
    tamper_resurrect(&fx.paths);
    std::fs::write(set_file(&fx.paths, "research"), b"").unwrap();
    let rebuilt = rebuild_in(&fx.paths, "research");
    assert!(rebuilt.is_err(), "emptied set passed reindex: {rebuilt:?}");
    let outcome = ask_in(&fx.paths, "research", &[], QUERY, "");
    assert!(outcome.is_err(), "ask did not fail closed: {outcome:?}");
}

#[test]
fn f2_with_forged_index() {
    let fx = fixture("f2-forged-index");
    approve_then_revoke(&fx.paths);
    rebuild_in(&fx.paths, "research").unwrap();
    tamper_resurrect(&fx.paths);
    forge_index_approved(&fx.paths, "research");
    let outcome = ask_in(&fx.paths, "research", &[], QUERY, "");
    assert!(
        !ready_with(&outcome, OLD_ID),
        "SECURITY F2 forged index: terminated claim returned: {outcome:?}"
    );
}

#[test]
fn reindex_rejects_set_head_mismatch() {
    let fx = fixture("set-head-mismatch");
    approve_then_revoke(&fx.paths);
    rebuild_in(&fx.paths, "research").unwrap();
    edit_set_field(&fx.paths, "research", "by", "mallory");
    let claim_before = std::fs::read(claim_path(&fx.paths, OLD_ID)).unwrap();
    let set_before = std::fs::read(set_file(&fx.paths, "research")).unwrap();
    let rebuilt = rebuild_in(&fx.paths, "research");
    assert!(rebuilt.is_err(), "set/head mismatch passed reindex");
    assert_eq!(
        claim_before,
        std::fs::read(claim_path(&fx.paths, OLD_ID)).unwrap()
    );
    assert_eq!(
        set_before,
        std::fs::read(set_file(&fx.paths, "research")).unwrap()
    );
}

#[test]
fn reindex_rejects_terminated_approved() {
    let fx = fixture("terminated-approved");
    approve_then_supersede(&fx.paths);
    tamper_resurrect(&fx.paths);
    let summary = rebuild_summary(&fx.paths, "research");
    assert_eq!(
        summary.rebuild_state, REBUILD_STATUS_REJECTED,
        "{summary:?}"
    );
    assert!(
        summary
            .invalid_claims
            .iter()
            .any(|invalid| invalid.path.contains(OLD_ID)),
        "{:?}",
        summary.invalid_claims
    );
}

#[test]
fn read_include_respects_secondary_set() {
    let fx = fixture("include-secondary");
    let t0 = Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap();
    create_workspace(&fx.paths, "personal", &FixedClock::new(t0)).unwrap();
    approve_then_revoke_in(&fx.paths, "personal");
    tamper_future_at_in(&fx.paths, "personal");
    rebuild_in(&fx.paths, "research").unwrap();
    let _ = rebuild_in(&fx.paths, "personal");
    // Positive control: before termination the secondary claim is trusted.
    let before = ask_in(
        &fx.paths,
        "research",
        &["personal"],
        QUERY,
        "2026-08-10T00:00:00Z",
    );
    assert!(ready_with(&before, OLD_ID), "control: {before:?}");
    let now = ask_in(
        &fx.paths,
        "research",
        &["personal"],
        QUERY,
        &rfc3339(Utc::now()),
    );
    assert!(
        !ready_with(&now, OLD_ID),
        "SECURITY include: terminated secondary claim returned: {now:?}"
    );
}

#[test]
fn read_closure_breaks_on_terminated_support() {
    let fx = fixture("closure-support");
    store_at(&fx.paths, approved_at())
        .write_draft("research", draft(OLD_ID, "Refund policy", OLD_BODY))
        .unwrap();
    store_at(&fx.paths, approved_at())
        .approve("research", OLD_ID)
        .unwrap();
    let mut derived = draft(MID_ID, "Derived note", MID_BODY);
    derived.basis = CLAIM_BASIS_DERIVED.into();
    derived.supporting_claim_ids = vec![OLD_ID.into()];
    store_at(&fx.paths, approved_at())
        .write_draft("research", derived)
        .unwrap();
    store_at(&fx.paths, approved_at())
        .approve("research", MID_ID)
        .unwrap();
    store_at(&fx.paths, terminated_at())
        .revoke("research", OLD_ID, "owner withdrew claim")
        .unwrap();
    tamper_resurrect(&fx.paths);
    let summary = rebuild_summary(&fx.paths, "research");
    assert!(
        summary
            .invalid_claims
            .iter()
            .any(|invalid| invalid.path.contains(MID_ID)),
        "claim supported by a terminated claim stayed valid: {summary:?}"
    );
}

#[test]
fn read_asof_gap_without_entry() {
    // Positive control: a lifecycle revoke records an entry, so the claim is
    // trusted before the entry's time.
    let control = fixture("asof-control");
    approve_then_revoke(&control.paths);
    rebuild_in(&control.paths, "research").unwrap();
    let trusted = ask_in(
        &control.paths,
        "research",
        &[],
        QUERY,
        "2026-08-10T00:00:00Z",
    );
    assert!(ready_with(&trusted, OLD_ID), "control: {trusted:?}");

    // A terminal transition with no set entry: as-of must not trust it.
    let fx = fixture("asof-no-entry");
    store_at(&fx.paths, approved_at())
        .write_draft("research", draft(OLD_ID, "Refund policy", OLD_BODY))
        .unwrap();
    let approved = store_at(&fx.paths, approved_at())
        .approve("research", OLD_ID)
        .unwrap();
    let mut claim = read_claim(&fx.paths, OLD_ID);
    claim.status = CLAIM_STATUS_REVOKED.into();
    claim.transitions.push(ClaimTransition {
        kind: CLAIM_TRANSITION_REVOKE.into(),
        at: rfc3339(terminated_at()),
        by: "owner".into(),
        reason: "hand-written revoke".into(),
        prior_verification_digest: approved.verified_digest.clone(),
        ..ClaimTransition::default()
    });
    write_tampered(&fx.paths, &claim);
    assert!(!set_file(&fx.paths, "research").exists());
    let rebuilt = rebuild_in(&fx.paths, "research");
    let outcome = ask_in(&fx.paths, "research", &[], QUERY, "2026-08-10T00:00:00Z");
    assert!(
        !ready_with(&outcome, OLD_ID),
        "terminal claim without a set entry trusted as-of; {rebuilt:?}; {outcome:?}"
    );
}

const NEW_QUERY: &str = "returns policy";

/// A clean index whose ask for NEW_ID is ready; the set holds one entry.
fn ready_with_set(name: &str) -> Fixture {
    let fx = fixture(name);
    approve_then_supersede(&fx.paths);
    assert!(set_file(&fx.paths, "research").exists());
    rebuild_in(&fx.paths, "research").unwrap();
    let baseline = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(ready_with(&baseline, NEW_ID), "baseline: {baseline:?}");
    fx
}

#[test]
fn trust_input_set_edit_fails_closed() {
    let fx = ready_with_set("trust-set-edit");
    edit_set_field(&fx.paths, "research", "by", "mallory");
    let outcome = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(outcome.is_err(), "edited set left ask ready: {outcome:?}");
}

#[test]
fn trust_input_set_delete_fails_closed() {
    let fx = ready_with_set("trust-set-delete");
    std::fs::remove_file(set_file(&fx.paths, "research")).unwrap();
    let outcome = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(outcome.is_err(), "deleted set left ask ready: {outcome:?}");
}

#[test]
fn trust_input_set_create_fails_closed() {
    use std::os::unix::fs::OpenOptionsExt;
    let fx = fixture("trust-set-create");
    store_at(&fx.paths, approved_at())
        .write_draft("research", draft(NEW_ID, "Returns policy", NEW_BODY))
        .unwrap();
    store_at(&fx.paths, approved_at())
        .approve("research", NEW_ID)
        .unwrap();
    let set = set_file(&fx.paths, "research");
    assert!(!set.exists(), "approve alone must not create the set");
    rebuild_in(&fx.paths, "research").unwrap();
    let baseline = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(ready_with(&baseline, NEW_ID), "baseline: {baseline:?}");
    std::fs::create_dir_all(set.parent().unwrap()).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&set)
        .unwrap();
    let outcome = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(outcome.is_err(), "created set left ask ready: {outcome:?}");
}

// --- T4b: a set entry terminates its claim id at every digest -------------

/// Tampers OLD_ID's body and recomputes its verified.digest without a key;
/// returns the original signed bytes.
fn tamper_recompute_digest(paths: &Paths) -> Vec<u8> {
    let original = std::fs::read(claim_path(paths, OLD_ID)).unwrap();
    let mut claim = read_claim(paths, OLD_ID);
    claim.body = "termination marker refunds always need a receipt\n".into();
    claim.verified_digest = zbrain::claims::claim_verification_digest(&claim).unwrap();
    write_tampered(paths, &claim);
    original
}

fn approve_old(paths: &Paths) {
    store_at(paths, approved_at())
        .write_draft("research", draft(OLD_ID, "Refund policy", OLD_BODY))
        .unwrap();
    store_at(paths, approved_at())
        .approve("research", OLD_ID)
        .unwrap();
}

/// Restores the signed bytes, reindexes, and checks that no trusted path
/// serves OLD_ID.
fn assert_restored_untrusted(paths: &Paths, original: &[u8], finding: &str) {
    std::fs::write(claim_path(paths, OLD_ID), original).unwrap();
    let restored = read_claim(paths, OLD_ID);
    assert_eq!(restored.status, CLAIM_STATUS_APPROVED);
    let rebuilt = reindex(paths);
    let outcome = ask(paths, &rfc3339(Utc::now()));
    assert!(
        !matches!(&outcome.0, Some(ids) if ids.iter().any(|id| id == OLD_ID)),
        "SECURITY {finding}: restored claim {OLD_ID} ready in ask; {rebuilt}; {}",
        outcome.1
    );
    let store = ClaimStore::new(paths.clone());
    let read = store.read_trusted("research", OLD_ID);
    assert!(
        !matches!(&read, Ok(claim) if claim.status == CLAIM_STATUS_APPROVED),
        "SECURITY {finding}: read_trusted served the restored claim as approved"
    );
    let scan = store.scan_workspace_trusted("research").unwrap();
    assert!(
        !scan.claims.iter().any(|claim| claim.id == OLD_ID),
        "SECURITY {finding}: scan_workspace_trusted kept the restored claim"
    );
}

#[test]
fn f2_tampered_then_revoked_restore() {
    let fx = fixture("tampered-revoked-restore");
    approve_old(&fx.paths);
    let original = tamper_recompute_digest(&fx.paths);
    store_at(&fx.paths, terminated_at())
        .revoke("research", OLD_ID, "owner withdrew claim")
        .expect("a tampered approved claim stays revocable");
    assert_eq!(read_claim(&fx.paths, OLD_ID).status, CLAIM_STATUS_REVOKED);
    assert_restored_untrusted(&fx.paths, &original, "tampered-revoke-restore");
}

#[test]
fn f2_tampered_then_superseded_restore() {
    let fx = fixture("tampered-superseded-restore");
    approve_old(&fx.paths);
    let original = tamper_recompute_digest(&fx.paths);
    store_at(&fx.paths, terminated_at())
        .write_superseding_draft(
            "research",
            OLD_ID,
            draft(NEW_ID, "Returns policy", NEW_BODY),
        )
        .unwrap();
    store_at(&fx.paths, terminated_at())
        .approve("research", NEW_ID)
        .expect("a tampered approved claim stays supersedable");
    assert_eq!(
        read_claim(&fx.paths, OLD_ID).status,
        CLAIM_STATUS_SUPERSEDED
    );
    assert_restored_untrusted(&fx.paths, &original, "tampered-supersede-restore");
}

#[test]
fn read_asof_uses_earliest_entry() {
    let fx = fixture("asof-earliest");
    approve_then_revoke(&fx.paths);
    let root = workspace_root(&fx.paths, "research");
    let recorded = zbrain::termination::read_set(&root, "research").unwrap();
    assert_eq!(recorded.len(), 1);
    let later = recorded[0].clone();
    assert_eq!(later.at, rfc3339(terminated_at()));
    // A second entry for the same id at another digest and an earlier time,
    // written first so neither first-wins by digest nor last-wins picks it.
    let earlier = zbrain::termination::TerminationEntry {
        digest: format!("sha256:{}", "a".repeat(64)),
        at: "2026-08-12T10:00:00Z".into(),
        ..later.clone()
    };
    let keys = zbrain::signing::KeyStore::open(&fx.paths).unwrap();
    let head = zbrain::termination::head_path(&fx.paths.key_dir, &fx.paths.runtime_dir, "research")
        .unwrap();
    std::fs::remove_file(head).unwrap();
    std::fs::remove_file(set_file(&fx.paths, "research")).unwrap();
    zbrain::termination::seed(
        &keys,
        &fx.paths.runtime_dir,
        "research",
        &root,
        &[earlier, later],
        terminated_at(),
    )
    .unwrap();
    assert_eq!(
        zbrain::termination::read_set(&root, "research")
            .unwrap()
            .len(),
        2
    );
    rebuild_in(&fx.paths, "research").unwrap();
    let before = ask_in(&fx.paths, "research", &[], QUERY, "2026-08-10T00:00:00Z");
    assert!(ready_with(&before, OLD_ID), "control: {before:?}");
    let between = ask_in(&fx.paths, "research", &[], QUERY, "2026-08-15T00:00:00Z");
    assert!(
        matches!(&between, Ok((status, ids)) if status == "gap" && ids.is_empty()),
        "as-of between two entries must be gap (earliest termination wins): {between:?}"
    );
}

#[test]
fn f2_tampered_restore_with_forged_index() {
    // The query path's own lookup: the index is forged to match the
    // restored bytes, so only trusted_claim_at stands between them and ask.
    let fx = fixture("tampered-restore-forged");
    approve_old(&fx.paths);
    let original = tamper_recompute_digest(&fx.paths);
    store_at(&fx.paths, terminated_at())
        .revoke("research", OLD_ID, "owner withdrew claim")
        .unwrap();
    rebuild_in(&fx.paths, "research").unwrap();
    std::fs::write(claim_path(&fx.paths, OLD_ID), &original).unwrap();
    forge_index_approved(&fx.paths, "research");
    // The indexed row still carries the tampered body and digest; bind it to
    // the restored canonical file. Both bodies match QUERY in the FTS index.
    let restored = read_claim(&fx.paths, OLD_ID);
    let db = IndexStore::new(fx.paths.clone())
        .database_path("research")
        .unwrap();
    let changed = rusqlite::Connection::open(db)
        .unwrap()
        .execute(
            "update claims set body = ?, verification_digest = ? where id = ?",
            rusqlite::params![&restored.body, &restored.verified_digest, OLD_ID],
        )
        .unwrap();
    assert_eq!(changed, 1);
    let outcome = ask(&fx.paths, &rfc3339(Utc::now()));
    assert!(
        !matches!(&outcome.0, Some(ids) if ids.iter().any(|id| id == OLD_ID)),
        "SECURITY forged index: restored claim ready; {}",
        outcome.1
    );
    let as_of = ask(&fx.paths, "2026-08-10T00:00:00Z");
    assert!(
        !matches!(&as_of.0, Some(ids) if ids.iter().any(|id| id == OLD_ID)),
        "SECURITY forged index as-of: restored approved claim with its id in the set trusted; {}",
        as_of.1
    );
}

// ---------------------------------------------------------------------------
// T5a: every trusted read path checks the set against the LIVE owner-signed
// head. The forged indexes below copy the live head's counter and digest into
// the index (an attacker can read the head), so the stored-head staleness
// check cannot be what stops them: only the live set-versus-head check can.
// ---------------------------------------------------------------------------

/// The live head's (counter, set_digest), read from the key dir as an
/// attacker without the private key could.
fn live_head_fields(paths: &Paths, workspace: &str) -> (i64, String) {
    let head =
        zbrain::termination::head_path(&paths.key_dir, &paths.runtime_dir, workspace).unwrap();
    let text = std::fs::read_to_string(head).unwrap();
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(&format!("{name}: ")))
            .unwrap_or_else(|| panic!("head has no {name}: {text}"))
            .trim_matches('"')
            .to_string()
    };
    (field("counter").parse().unwrap(), field("set_digest"))
}

/// Forges the published index of \`workspace\` to match the files on disk:
/// rehashes every recorded trust input, drops the rows of a deleted input,
/// optionally relabels OLD_ID as approved, and copies the live head fields
/// into the stored head state when the index has one.
fn forge_index_live(paths: &Paths, workspace: &str, relabel_old_approved: bool) {
    use std::os::unix::fs::MetadataExt;
    let root = workspace_root(paths, workspace);
    let db = IndexStore::new(paths.clone())
        .database_path(workspace)
        .unwrap();
    let conn = rusqlite::Connection::open(db).unwrap();
    if relabel_old_approved {
        let changed = conn
            .execute(
                "update claims set status = 'approved' where id = ?",
                [OLD_ID],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }
    let rows: Vec<(String, String)> = conn
        .prepare("select path, kind from trust_inputs order by path")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut entries = Vec::new();
    for (path, kind) in rows {
        let Ok(bytes) = std::fs::read(root.join(&path)) else {
            conn.execute("delete from trust_inputs where path = ?", [&path])
                .unwrap();
            conn.execute("delete from trust_input_mtimes where path = ?", [&path])
                .unwrap();
            continue;
        };
        let info = std::fs::metadata(root.join(&path)).unwrap();
        let sha = sha256_hex(&bytes);
        conn.execute(
            "update trust_inputs set byte_length = ?, sha256 = ? where path = ?",
            rusqlite::params![bytes.len() as i64, &sha, &path],
        )
        .unwrap();
        conn.execute(
            "update trust_input_mtimes set modified_at = ?, change_token = ? where path = ?",
            rusqlite::params![
                info.mtime() * 1_000_000_000 + info.mtime_nsec(),
                info.ctime() * 1_000_000_000 + info.ctime_nsec(),
                path
            ],
        )
        .unwrap();
        entries.push(zbrain::manifest::TrustInput {
            path,
            kind,
            byte_length: bytes.len() as i64,
            sha256: sha,
        });
    }
    let digest = sha256_hex(&serde_json::to_vec(&entries).unwrap());
    conn.execute("update rebuild_state set manifest_digest = ?", [digest])
        .unwrap();
    let has_head_state: bool = conn
        .query_row(
            "select count(*) > 0 from sqlite_master where type = 'table' and name = 'termination_state'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    if has_head_state {
        let (counter, set_digest) = live_head_fields(paths, workspace);
        conn.execute(
            "update termination_state set head_counter = ?, set_digest = ?",
            rusqlite::params![counter, set_digest],
        )
        .unwrap();
    }
}

/// No ask outcome may serve OLD_ID as trusted, with or without as-of.
fn assert_ask_never_serves_old(paths: &Paths, workspace: &str, includes: &[&str], finding: &str) {
    for as_of in ["", "2026-08-10T00:00:00Z"] {
        let as_of = if as_of.is_empty() {
            String::new()
        } else {
            as_of.to_string()
        };
        let outcome = ask_in(paths, workspace, includes, QUERY, &as_of);
        assert!(
            !ready_with(&outcome, OLD_ID),
            "SECURITY {finding} (as_of={as_of:?}): terminated claim served: {outcome:?}"
        );
    }
    let now = ask_in(paths, workspace, includes, QUERY, &rfc3339(Utc::now()));
    assert!(
        !ready_with(&now, OLD_ID),
        "SECURITY {finding} (as_of=now): terminated claim served: {now:?}"
    );
}

/// The index-free trusted reads (status, viewer, MCP read) never serve OLD_ID.
fn assert_reads_never_serve_old(paths: &Paths, workspace: &str, finding: &str) {
    let store = ClaimStore::new(paths.clone());
    let read = store.read_trusted(workspace, OLD_ID);
    assert!(
        !matches!(&read, Ok(claim) if claim.status == CLAIM_STATUS_APPROVED),
        "SECURITY {finding}: read_trusted served the restored claim as approved"
    );
    if let Ok(scan) = store.scan_workspace_trusted(workspace) {
        assert!(
            !scan.claims.iter().any(|claim| claim.id == OLD_ID),
            "SECURITY {finding}: scan_workspace_trusted kept the restored claim"
        );
    }
}

#[test]
fn head_live_f2_set_and_index() {
    let fx = fixture("live-f2-set-index");
    approve_then_revoke(&fx.paths);
    rebuild_in(&fx.paths, "research").unwrap();
    tamper_resurrect(&fx.paths);
    std::fs::write(set_file(&fx.paths, "research"), b"").unwrap();
    forge_index_live(&fx.paths, "research", true);
    assert_ask_never_serves_old(&fx.paths, "research", &[], "F2 claim+set+index");
    assert_reads_never_serve_old(&fx.paths, "research", "F2 claim+set+index");
}

#[test]
fn head_live_f1_entry_and_index() {
    let fx = fixture("live-f1-entry-index");
    approve_then_revoke(&fx.paths);
    rebuild_in(&fx.paths, "research").unwrap();
    let future = rfc3339(Utc::now() + Duration::days(365));
    tamper_future_at(&fx.paths);
    edit_set_field(&fx.paths, "research", "at", &future);
    forge_index_live(&fx.paths, "research", false);
    let outcome = ask_in(&fx.paths, "research", &[], QUERY, &rfc3339(Utc::now()));
    assert!(
        !ready_with(&outcome, OLD_ID),
        "SECURITY F1 entry+index: terminated claim served as-of now: {outcome:?}"
    );
    assert!(
        outcome.is_err(),
        "edited set did not fail closed: {outcome:?}"
    );
}

#[test]
fn head_live_set_deleted_forged_index() {
    let fx = fixture("live-set-deleted");
    approve_then_revoke(&fx.paths);
    rebuild_in(&fx.paths, "research").unwrap();
    tamper_resurrect(&fx.paths);
    std::fs::remove_file(set_file(&fx.paths, "research")).unwrap();
    forge_index_live(&fx.paths, "research", true);
    assert_ask_never_serves_old(&fx.paths, "research", &[], "set deleted+index");
    assert_reads_never_serve_old(&fx.paths, "research", "set deleted+index");
}

#[test]
fn head_live_symlinked_home() {
    let fx = fixture("live-symlinked-home");
    approve_then_revoke(&fx.paths);
    rebuild_in(&fx.paths, "research").unwrap();
    // The same runtime reached through a symlinked ZBRAIN_HOME.
    let link = fx.dir.join("zbrain-home-link");
    std::os::unix::fs::symlink(&fx.paths.runtime_dir, &link).unwrap();
    let mut linked = Paths::resolve(Options {
        cwd: Some(fx.dir.join("project")),
        home_dir: Some(fx.dir.clone()),
        runtime_dir: Some(link.clone()),
    })
    .unwrap();
    linked.key_dir = fx.paths.key_dir.clone();
    assert_ne!(linked.runtime_dir, fx.paths.runtime_dir);
    // Control: through the link the head is found and the set verifies.
    let control = ask_in(&linked, "research", &[], QUERY, "2026-08-10T00:00:00Z");
    assert!(ready_with(&control, OLD_ID), "control: {control:?}");
    tamper_resurrect(&fx.paths);
    std::fs::remove_file(set_file(&fx.paths, "research")).unwrap();
    forge_index_live(&fx.paths, "research", true);
    assert_ask_never_serves_old(&linked, "research", &[], "symlinked home");
    assert_reads_never_serve_old(&linked, "research", "symlinked home");
}

#[test]
fn head_live_include_secondary() {
    let fx = fixture("live-include");
    let t0 = Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap();
    create_workspace(&fx.paths, "personal", &FixedClock::new(t0)).unwrap();
    approve_then_revoke_in(&fx.paths, "personal");
    rebuild_in(&fx.paths, "research").unwrap();
    rebuild_in(&fx.paths, "personal").unwrap();
    let mut claim = read_claim_in(&fx.paths, "personal", OLD_ID);
    claim.transitions.pop().unwrap();
    claim.status = CLAIM_STATUS_APPROVED.into();
    write_claim_in(&fx.paths, "personal", &claim);
    std::fs::write(set_file(&fx.paths, "personal"), b"").unwrap();
    forge_index_live(&fx.paths, "personal", true);
    assert_ask_never_serves_old(&fx.paths, "research", &["personal"], "include secondary");
}

/// Whether the viewer page lists OLD_ID.
fn viewer_lists_old(paths: &Paths) -> bool {
    let page = String::from_utf8(zbrain::view::render_page(paths).unwrap()).unwrap();
    page.contains(OLD_ID)
}

/// Whether MCP resources/read of OLD_ID returns its content.
fn mcp_read_serves_old(paths: &Paths) -> bool {
    let uri = format!("zbrain://workspace/research/claim/{OLD_ID}");
    let requests = format!(
        "{}\n{}\n{}\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"zbrain-termination-head","version":"0"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":uri}}),
    );
    let registry = ZbrainRegistry::new(paths.clone(), Box::new(FixedClock::new(Utc::now())));
    let mut server = Server::new(
        registry,
        McpOptions {
            version: "termination-head".to_string(),
            ..Default::default()
        },
    );
    let mut transport = MemoryTransport::with_requests(requests.into_bytes());
    server.run(&mut transport).unwrap();
    let frames = String::from_utf8(transport.into_writer()).unwrap();
    let read = frames.lines().nth(1).unwrap_or_default().to_string();
    let response: serde_json::Value = serde_json::from_str(&read).unwrap();
    response["result"]["contents"]
        .as_array()
        .is_some_and(|contents| {
            contents.iter().any(|content| {
                content["text"]
                    .as_str()
                    .is_some_and(|text| text.contains(OLD_ID))
            })
        })
}

/// MCP memory_status for research: the tool output's JSON.
fn mcp_status(paths: &Paths) -> serde_json::Value {
    let requests = format!(
        "{}\n{}\n{}\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"zbrain-termination-head","version":"0"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_status","arguments":{"workspace":"research"}}}),
    );
    let registry = ZbrainRegistry::new(paths.clone(), Box::new(FixedClock::new(Utc::now())));
    let mut server = Server::new(
        registry,
        McpOptions {
            version: "termination-head".to_string(),
            ..Default::default()
        },
    );
    let mut transport = MemoryTransport::with_requests(requests.into_bytes());
    server.run(&mut transport).unwrap();
    let frames = String::from_utf8(transport.into_writer()).unwrap();
    let line = frames.lines().nth(1).unwrap_or_default().to_string();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("memory_status returned no text: {line}"));
    serde_json::from_str(text).unwrap()
}

#[test]
fn head_live_viewer_and_mcp_read() {
    for (name, delete) in [("live-reads-emptied", false), ("live-reads-deleted", true)] {
        let fx = fixture(name);
        approve_old(&fx.paths);
        rebuild_in(&fx.paths, "research").unwrap();
        // Control: while honestly approved, every read path serves it.
        assert!(viewer_lists_old(&fx.paths), "{name}: control viewer");
        assert!(mcp_read_serves_old(&fx.paths), "{name}: control MCP read");
        store_at(&fx.paths, terminated_at())
            .revoke("research", OLD_ID, "owner withdrew claim")
            .unwrap();
        rebuild_in(&fx.paths, "research").unwrap();
        IndexStore::new(fx.paths.clone())
            .check_fresh("research")
            .expect("control: fresh after the revoke");
        let clean = mcp_status(&fx.paths);
        assert_ne!(clean["rebuild_state"], "rejected", "control: {clean}");
        tamper_resurrect(&fx.paths);
        if delete {
            std::fs::remove_file(set_file(&fx.paths, "research")).unwrap();
        } else {
            std::fs::write(set_file(&fx.paths, "research"), b"").unwrap();
        }
        forge_index_live(&fx.paths, "research", true);
        assert_reads_never_serve_old(&fx.paths, "research", name);
        assert!(
            !viewer_lists_old(&fx.paths),
            "SECURITY {name}: viewer page lists the restored claim"
        );
        assert!(
            !mcp_read_serves_old(&fx.paths),
            "SECURITY {name}: MCP resources/read served the restored claim"
        );
        // status / memory_status: the forged index is not reported fresh.
        let fresh = IndexStore::new(fx.paths.clone()).check_fresh("research");
        assert!(fresh.is_err(), "SECURITY {name}: check_fresh passed");
        let status = mcp_status(&fx.paths);
        assert_eq!(
            status["rebuild_state"], "rejected",
            "SECURITY {name}: memory_status reported the forged index: {status}"
        );
    }
}

/// Rewrites the anchor so its only key is retired at \`boundary\`.
fn retire_key_at(paths: &Paths, boundary: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = paths.key_dir.join(zbrain::signing::KEY_STATE_FILE);
    let before = std::fs::read_to_string(&path).unwrap();
    let state_line = before
        .lines()
        .find(|line| line.trim_start().starts_with("state: "))
        .unwrap_or_else(|| panic!("no state line: {before}"));
    assert!(state_line.contains("active"), "{before}");
    let indent = &state_line[..state_line.len() - state_line.trim_start().len()];
    let after = before.replacen(
        state_line,
        &format!("{indent}state: retired\n{indent}retired_at: \"{boundary}\""),
        1,
    );
    std::fs::write(&path, after).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    zbrain::signing::KeyStore::open(paths).expect("the retired anchor still loads");
}

#[test]
fn head_live_revoked_key_head() {
    let fx = fixture("live-key-head");
    store_at(&fx.paths, approved_at())
        .write_draft("research", draft(NEW_ID, "Returns policy", NEW_BODY))
        .unwrap();
    store_at(&fx.paths, approved_at())
        .approve("research", NEW_ID)
        .unwrap();
    approve_then_revoke(&fx.paths);
    rebuild_in(&fx.paths, "research").unwrap();
    let control = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(ready_with(&control, NEW_ID), "control: {control:?}");
    // The key stays valid for the approvals (2026-08-05) but not for the
    // head it signed at the revoke (2026-08-20): key_allows_at refuses it.
    retire_key_at(&fx.paths, "2026-08-10T00:00:00Z");
    let claim_ok = ClaimStore::new(fx.paths.clone()).read("research", NEW_ID);
    assert!(claim_ok.is_ok());
    let outcome = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(
        outcome.is_err(),
        "a head the key may not sign at signed_at left ask ready: {outcome:?}"
    );
    let read = ClaimStore::new(fx.paths.clone()).read_trusted("research", NEW_ID);
    assert!(
        read.is_err(),
        "read_trusted served a claim under a refused head: {read:?}"
    );
    let rebuilt = rebuild_in(&fx.paths, "research");
    assert!(
        rebuilt.is_err(),
        "reindex accepted a refused head: {rebuilt:?}"
    );
}

#[test]
fn head_live_conflict_target_restored() {
    let fx = fixture("live-conflict-target");
    store_at(&fx.paths, approved_at())
        .write_draft("research", draft(OLD_ID, "Refund policy", OLD_BODY))
        .unwrap();
    store_at(&fx.paths, approved_at())
        .approve("research", OLD_ID)
        .unwrap();
    let mut declarer = draft(NEW_ID, "Returns policy", NEW_BODY);
    declarer.conflicts_with = vec![OLD_ID.into()];
    store_at(&fx.paths, approved_at())
        .write_draft("research", declarer)
        .unwrap();
    store_at(&fx.paths, approved_at())
        .approve("research", NEW_ID)
        .unwrap();
    rebuild_in(&fx.paths, "research").unwrap();
    let blocked = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(
        matches!(&blocked, Ok((status, _)) if status == "blocked"),
        "control: a trusted conflict target blocks: {blocked:?}"
    );
    store_at(&fx.paths, terminated_at())
        .revoke("research", OLD_ID, "owner withdrew claim")
        .unwrap();
    rebuild_in(&fx.paths, "research").unwrap();
    // The revoked target is restored on disk and the index forged to match.
    tamper_resurrect(&fx.paths);
    forge_index_live(&fx.paths, "research", true);
    let outcome = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(
        outcome.is_err(),
        "SECURITY N4: a restored terminated conflict target was dropped instead of failing closed: {outcome:?}"
    );
}

use std::os::unix::fs::PermissionsExt;

fn head_file(paths: &Paths, workspace: &str) -> PathBuf {
    zbrain::termination::head_path(&paths.key_dir, &paths.runtime_dir, workspace).unwrap()
}

#[test]
fn trust_input_head_edit_fails_closed() {
    let fx = ready_with_set("trust-head-edit");
    let head = head_file(&fx.paths, "research");
    let text = std::fs::read_to_string(&head).unwrap();
    assert!(text.contains("counter: 1\n"), "{text}");
    std::fs::write(&head, text.replace("counter: 1\n", "counter: 2\n")).unwrap();
    let outcome = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(outcome.is_err(), "edited head left ask ready: {outcome:?}");
}

#[test]
fn trust_input_head_delete_fails_closed() {
    let fx = ready_with_set("trust-head-delete");
    std::fs::remove_file(head_file(&fx.paths, "research")).unwrap();
    let outcome = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(outcome.is_err(), "deleted head left ask ready: {outcome:?}");
}

#[test]
fn trust_input_head_create_fails_closed() {
    let fx = fixture("trust-head-create");
    store_at(&fx.paths, approved_at())
        .write_draft("research", draft(NEW_ID, "Returns policy", NEW_BODY))
        .unwrap();
    store_at(&fx.paths, approved_at())
        .approve("research", NEW_ID)
        .unwrap();
    // A legacy workspace: no set, no head, no intent (NG6).
    let head = head_file(&fx.paths, "research");
    let signed = std::fs::read(&head).unwrap();
    std::fs::remove_file(&head).unwrap();
    rebuild_in(&fx.paths, "research").unwrap();
    let baseline = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(ready_with(&baseline, NEW_ID), "baseline: {baseline:?}");
    std::fs::write(&head, signed).unwrap();
    std::fs::set_permissions(&head, std::fs::Permissions::from_mode(0o600)).unwrap();
    let outcome = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(outcome.is_err(), "created head left ask ready: {outcome:?}");
}

#[test]
fn trust_input_intent_create_fails_closed() {
    let fx = ready_with_set("trust-intent-create");
    let intent =
        zbrain::termination::intent_path(&fx.paths.key_dir, &fx.paths.runtime_dir, "research")
            .unwrap();
    let line = b"{\"id\":\"clm_0000000000000000000000000000e009\"}\n";
    let mut body = format!("{}\n", sha256_hex(line)).into_bytes();
    body.extend_from_slice(line);
    std::fs::write(&intent, body).unwrap();
    std::fs::set_permissions(&intent, std::fs::Permissions::from_mode(0o600)).unwrap();
    let outcome = ask_in(&fx.paths, "research", &[], NEW_QUERY, "");
    assert!(
        outcome.is_err(),
        "pending intent left ask ready: {outcome:?}"
    );
}

// ---- seed (T6, R5) ----

use std::cell::RefCell;
use std::rc::Rc;

use zbrain::cli::{new_app, App, PromptSource};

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

impl SharedOut {
    fn text(&self) -> String {
        String::from_utf8(self.0.borrow().clone()).unwrap()
    }
}

/// The seed runs after the claims were terminated and before the F1 forged
/// `at` (one year after the real now).
fn seed_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 9, 0, 0).unwrap()
}

struct SeedCli {
    app: App,
    out: SharedOut,
    err: SharedOut,
}

impl SeedCli {
    fn new(paths: &Paths) -> Self {
        let out = SharedOut::default();
        let err = SharedOut::default();
        let mut app = new_app(paths.clone());
        app.stdout = Box::new(out.clone());
        app.stderr = Box::new(err.clone());
        app.stdin = Box::new(std::io::Cursor::new(Vec::new()));
        app.prompt = PromptSource::Scripted(Vec::new());
        app.clock = Arc::new(FixedClock::new(seed_time()));
        Self { app, out, err }
    }

    fn run(&mut self, argv: &[&str]) -> Result<String, String> {
        self.out.0.borrow_mut().clear();
        self.err.0.borrow_mut().clear();
        let argv: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
        self.app
            .run(&argv)
            .map(|()| self.out.text())
            .map_err(|err| format!("{err}; stderr = {}", self.err.text()))
    }

    /// `upgrade` as an owner who types the suffix of the digest just shown.
    fn upgrade_owner(&mut self) -> Result<serde_json::Value, String> {
        let err = self.err.clone();
        self.app.prompt = PromptSource::Live(Box::new(move || {
            let digest = shown_set_digest(&err.text()).expect("no set digest shown");
            digest[digest.len() - 16..].to_string()
        }));
        self.run(&["upgrade"])
            .map(|out| serde_json::from_str(&out).unwrap())
    }

    fn upgrade_answering(&mut self, answers: &[&str]) -> Result<serde_json::Value, String> {
        self.app.prompt =
            PromptSource::Scripted(answers.iter().map(|answer| answer.to_string()).collect());
        self.run(&["upgrade"])
            .map(|out| serde_json::from_str(&out).unwrap())
    }
}

fn shown_set_digest(stderr: &str) -> Option<String> {
    stderr
        .lines()
        .filter_map(|line| line.strip_prefix("set digest: "))
        .next_back()
        .map(|digest| digest.trim().to_string())
}

/// Removes the head and the set: the state of a workspace whose claims were
/// terminated before termination heads existed.
fn unseed(paths: &Paths) {
    std::fs::remove_file(head_file(paths, "research")).unwrap();
    std::fs::remove_file(set_file(paths, "research")).unwrap();
    assert!(matches!(
        zbrain::termination::diagnose(
            &zbrain::signing::KeyStore::open(paths).unwrap(),
            &paths.runtime_dir,
            "research",
            &workspace_root(paths, "research"),
        ),
        Err(zbrain::termination::HeadFinding::Unseeded(_))
    ));
}

fn set_entries(paths: &Paths) -> Vec<zbrain::termination::TerminationEntry> {
    zbrain::termination::read_set(&workspace_root(paths, "research"), "research").unwrap()
}

fn verified_set(paths: &Paths) -> zbrain::termination::VerifiedSet {
    zbrain::termination::verify(
        &zbrain::signing::KeyStore::open(paths).unwrap(),
        &paths.runtime_dir,
        "research",
        &workspace_root(paths, "research"),
    )
    .unwrap()
}

#[test]
fn seed_basic() {
    let fx = fixture("seed-basic");
    approve_then_revoke(&fx.paths);
    unseed(&fx.paths);

    let mut cli = SeedCli::new(&fx.paths);
    let report = cli.upgrade_owner().unwrap();
    let shown = shown_set_digest(&cli.err.text()).unwrap();
    assert!(
        cli.err
            .text()
            .contains(&format!("terminated {OLD_ID} revoked")),
        "the ceremony lists the entry: {}",
        cli.err.text()
    );
    assert_eq!(report["seed"]["status"], "seeded", "{report}");
    assert_eq!(report["seed"]["terminations"], 1, "{report}");
    assert_eq!(report["seed"]["set_digest"], shown, "{report}");

    let verified = verified_set(&fx.paths);
    assert_eq!(
        verified.head().set_digest,
        shown,
        "the head signs what was shown"
    );
    assert_eq!(verified.head().counter, 1);
    let entries = set_entries(&fx.paths);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, OLD_ID);
    assert_eq!(entries[0].kind, "revoked");
    assert_eq!(entries[0].at, rfc3339(terminated_at()));

    // F2 after the seed: the restored claim is in the signed set.
    tamper_resurrect(&fx.paths);
    assert_not_trusted("seed_basic F2", &reindex(&fx.paths), ask(&fx.paths, ""));
}

#[test]
fn seed_clamps_future_at() {
    let fx = fixture("seed-clamp");
    approve_then_revoke(&fx.paths);
    let forged = tamper_future_at(&fx.paths);
    assert!(forged > seed_time());
    unseed(&fx.paths);

    let mut cli = SeedCli::new(&fx.paths);
    let report = cli.upgrade_owner().unwrap();
    assert_eq!(report["seed"]["status"], "seeded", "{report}");
    let entries = set_entries(&fx.paths);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, OLD_ID);
    assert_eq!(
        entries[0].at,
        rfc3339(seed_time()),
        "a future at is clamped"
    );
    assert_not_trusted(
        "seed_clamps_future_at",
        &reindex(&fx.paths),
        ask(&fx.paths, &rfc3339(Utc::now())),
    );
}

#[test]
fn seed_includes_signed_supersedes() {
    let fx = fixture("seed-supersedes");
    approve_then_supersede(&fx.paths);
    unseed(&fx.paths);
    // Before the seed a writer restores the predecessor: no terminated row
    // names it any more, only the signed successor's `supersedes`.
    tamper_resurrect(&fx.paths);
    assert_eq!(read_claim(&fx.paths, OLD_ID).status, CLAIM_STATUS_APPROVED);

    let mut cli = SeedCli::new(&fx.paths);
    let report = cli.upgrade_owner().unwrap();
    assert_eq!(report["seed"]["status"], "seeded", "{report}");
    let entries = set_entries(&fx.paths);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].id, OLD_ID);
    assert_eq!(entries[0].kind, "superseded");
    assert_eq!(
        entries[0].at,
        read_claim(&fx.paths, NEW_ID).verified_at,
        "the successor's signed verified.at"
    );
    assert_not_trusted(
        "seed_includes_signed_supersedes",
        &reindex(&fx.paths),
        ask(&fx.paths, ""),
    );
}

#[test]
fn seed_refuses_a_successor_whose_signature_no_longer_verifies() {
    let fx = fixture("seed-unsigned-successor");
    approve_then_supersede(&fx.paths);
    unseed(&fx.paths);
    tamper_resurrect(&fx.paths);
    // The successor still carries a signature that no longer verifies: its
    // supersedes is writer-controlled, and skipping it would drop OLD.
    let path = claim_path(&fx.paths, NEW_ID);
    let text = std::fs::read_to_string(&path).unwrap();
    let forged = text.replacen("Returns policy", "Returns policy forged", 1);
    assert_ne!(text, forged);
    std::fs::write(&path, forged).unwrap();

    let mut cli = SeedCli::new(&fx.paths);
    let error = cli.upgrade_answering(&[]).unwrap_err();
    assert!(
        error.contains(&format!("claim {NEW_ID} names predecessors")),
        "{error}"
    );
    assert!(!head_file(&fx.paths, "research").exists());
}

#[test]
fn seed_refuses_reseed_on_mismatch() {
    let fx = fixture("seed-mismatch");
    approve_then_revoke(&fx.paths);
    edit_set_field(&fx.paths, "research", "at", "2030-01-01T00:00:00Z");
    let head = std::fs::read(head_file(&fx.paths, "research")).unwrap();
    let set = std::fs::read(set_file(&fx.paths, "research")).unwrap();

    let mut cli = SeedCli::new(&fx.paths);
    let error = cli.upgrade_answering(&[]).unwrap_err();
    assert!(
        error.contains("refusing to seed over a termination head that does not verify"),
        "{error}"
    );
    assert_eq!(
        std::fs::read(head_file(&fx.paths, "research")).unwrap(),
        head
    );
    assert_eq!(std::fs::read(set_file(&fx.paths, "research")).unwrap(), set);
}

#[test]
fn seed_skips_verified_head() {
    let fx = fixture("seed-skip");
    approve_then_revoke(&fx.paths);
    let head = std::fs::read(head_file(&fx.paths, "research")).unwrap();
    let set = std::fs::read(set_file(&fx.paths, "research")).unwrap();

    // No scripted answer: any prompt would fail the run.
    let mut cli = SeedCli::new(&fx.paths);
    let report = cli.upgrade_answering(&[]).unwrap();
    assert_eq!(report["seed"]["status"], "already_seeded", "{report}");
    assert_eq!(
        std::fs::read(head_file(&fx.paths, "research")).unwrap(),
        head
    );
    assert_eq!(std::fs::read(set_file(&fx.paths, "research")).unwrap(), set);
}

#[test]
fn seed_wrong_suffix_writes_nothing_and_reruns() {
    let fx = fixture("seed-wrong");
    approve_then_revoke(&fx.paths);
    unseed(&fx.paths);

    let mut cli = SeedCli::new(&fx.paths);
    let error = cli.upgrade_answering(&["0000000000000000"]).unwrap_err();
    assert!(error.contains("digest suffix mismatch"), "{error}");
    assert!(!head_file(&fx.paths, "research").exists());
    assert!(!set_file(&fx.paths, "research").exists());

    let report = cli.upgrade_owner().unwrap();
    assert_eq!(report["seed"]["status"], "seeded", "{report}");
}

#[test]
fn seed_refuses_an_invalid_claim_file() {
    let fx = fixture("seed-invalid");
    approve_then_revoke(&fx.paths);
    unseed(&fx.paths);
    // A duplicate id makes both files invalid: the scan would drop the
    // revoked claim, so the seed must refuse rather than leave it out.
    let original = claim_path(&fx.paths, OLD_ID);
    std::fs::copy(&original, original.with_file_name("copy.md")).unwrap();

    let mut cli = SeedCli::new(&fx.paths);
    let error = cli.upgrade_answering(&[]).unwrap_err();
    assert!(error.contains("invalid claim files"), "{error}");
    assert!(!head_file(&fx.paths, "research").exists());
}

#[test]
fn seed_unlocks_revoke_and_clears_doctor() {
    let fx = fixture("seed-unlocks");
    approve_then_revoke(&fx.paths);
    unseed(&fx.paths);
    store_at(&fx.paths, approved_at())
        .write_draft("research", draft(NEW_ID, "Returns policy", NEW_BODY))
        .unwrap();
    store_at(&fx.paths, approved_at())
        .approve("research", NEW_ID)
        .unwrap();
    let refused = store_at(&fx.paths, terminated_at())
        .revoke("research", NEW_ID, "withdrawn")
        .unwrap_err();
    assert!(refused.to_string().contains("zbrain upgrade"), "{refused}");

    let mut cli = SeedCli::new(&fx.paths);
    cli.upgrade_owner().unwrap();
    store_at(&fx.paths, terminated_at())
        .revoke("research", NEW_ID, "withdrawn")
        .unwrap();
    assert_eq!(set_entries(&fx.paths).len(), 2);
    IndexStore::new(fx.paths.clone())
        .rebuild("research")
        .unwrap();
    let doctor = cli.run(&["doctor"]);
    assert!(doctor.is_ok(), "{doctor:?}");
    assert!(
        !cli.out.text().contains("termination head"),
        "{}",
        cli.out.text()
    );
}

fn ask_ids(paths: &Paths, as_of: &str) -> Vec<String> {
    ask(paths, as_of).0.unwrap_or_default()
}

#[test]
fn seed_refuses_a_superseded_predecessor_hidden_as_draft() {
    let fx = fixture("seed-hidden-draft");
    approve_then_supersede(&fx.paths);
    unseed(&fx.paths);
    let mut claim = read_claim(&fx.paths, OLD_ID);
    claim.transitions.pop();
    claim.status = CLAIM_STATUS_DRAFT.into();
    write_tampered(&fx.paths, &claim);

    let mut cli = SeedCli::new(&fx.paths);
    let error = cli.upgrade_answering(&[]).unwrap_err();
    assert!(
        error.contains(&format!("{NEW_ID} supersedes {OLD_ID}")),
        "{error}"
    );
    assert!(!head_file(&fx.paths, "research").exists());
    assert!(!set_file(&fx.paths, "research").exists());
}

#[test]
fn seed_refuses_a_missing_superseded_predecessor() {
    let fx = fixture("seed-hidden-missing");
    approve_then_supersede(&fx.paths);
    unseed(&fx.paths);
    std::fs::remove_file(claim_path(&fx.paths, OLD_ID)).unwrap();

    let mut cli = SeedCli::new(&fx.paths);
    let error = cli.upgrade_answering(&[]).unwrap_err();
    assert!(
        error.contains(&format!("{NEW_ID} supersedes {OLD_ID}")),
        "{error}"
    );
    assert!(!head_file(&fx.paths, "research").exists());
}

#[test]
fn seed_bounds_a_superseded_at_by_the_successor() {
    let fx = fixture("seed-bound");
    approve_then_supersede(&fx.paths);
    tamper_future_at(&fx.paths);
    unseed(&fx.paths);

    let mut cli = SeedCli::new(&fx.paths);
    cli.upgrade_owner().unwrap();
    let entries = set_entries(&fx.paths);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].id, OLD_ID);
    assert_eq!(
        entries[0].at,
        read_claim(&fx.paths, NEW_ID).verified_at,
        "the successor's signed verified.at bounds a forged transition at"
    );
    reindex(&fx.paths);
    let between = rfc3339(terminated_at() + Duration::days(5));
    assert!(
        !ask_ids(&fx.paths, &between).contains(&OLD_ID.to_string()),
        "as-of after the supersede serves the old claim"
    );
}

#[test]
fn seed_ceremony_escapes_control_characters() {
    let fx = fixture("seed-escape");
    approve_then_revoke(&fx.paths);
    let mut claim = read_claim(&fx.paths, OLD_ID);
    claim.transitions.last_mut().unwrap().by =
        "owner\nterminations: 0\u{1b}[2K\u{202e}\u{2028}\\n".into();
    write_tampered(&fx.paths, &claim);
    unseed(&fx.paths);

    let mut cli = SeedCli::new(&fx.paths);
    cli.upgrade_owner().unwrap();
    let shown = cli.err.text();
    for hidden in ['\u{1b}', '\u{202e}', '\u{2028}'] {
        assert!(!shown.contains(hidden), "{hidden:?} in {shown:?}");
    }
    assert!(
        shown.contains("\\\\n"),
        "a literal backslash is escaped: {shown:?}"
    );
    assert_eq!(
        shown
            .lines()
            .filter(|line| line.starts_with("terminations: "))
            .count(),
        1,
        "{shown:?}"
    );
}

#[test]
fn seed_ceremony_labels_a_clamped_at() {
    let fx = fixture("seed-clamp-label");
    approve_then_revoke(&fx.paths);
    let forged = tamper_future_at(&fx.paths);
    unseed(&fx.paths);

    let mut cli = SeedCli::new(&fx.paths);
    cli.upgrade_owner().unwrap();
    assert!(
        cli.err
            .text()
            .contains(&format!("(clamped from {})", rfc3339(forged))),
        "{}",
        cli.err.text()
    );
}

const THIRD_ID: &str = "clm_0000000000000000000000000000e003";

fn third_approved_at() -> DateTime<Utc> {
    terminated_at() + Duration::days(3)
}

/// A -> B -> C: OLD superseded by NEW, then NEW superseded by THIRD.
fn approve_chain(paths: &Paths) {
    approve_then_supersede(paths);
    store_at(paths, third_approved_at())
        .write_superseding_draft(
            "research",
            NEW_ID,
            draft(THIRD_ID, "Returns policy third", NEW_BODY),
        )
        .unwrap();
    store_at(paths, third_approved_at())
        .approve("research", THIRD_ID)
        .unwrap();
    assert_eq!(read_claim(paths, NEW_ID).status, CLAIM_STATUS_SUPERSEDED);
}

#[test]
fn seed_follows_a_supersede_chain_past_a_resurrected_head() {
    let fx = fixture("seed-chain-resurrect");
    approve_chain(&fx.paths);
    unseed(&fx.paths);
    tamper_resurrect(&fx.paths);

    let mut cli = SeedCli::new(&fx.paths);
    cli.upgrade_owner().unwrap();
    let entries = set_entries(&fx.paths);
    let old = entries
        .iter()
        .find(|entry| entry.id == OLD_ID)
        .unwrap_or_else(|| panic!("the chain's first claim is in the set: {entries:?}"));
    assert_eq!(old.kind, "superseded");
    assert_eq!(old.at, read_claim(&fx.paths, NEW_ID).verified_at);
    assert_not_trusted(
        "seed_follows_a_supersede_chain_past_a_resurrected_head",
        &reindex(&fx.paths),
        ask(&fx.paths, ""),
    );
}

#[test]
fn seed_refuses_a_chain_predecessor_hidden_as_draft() {
    let fx = fixture("seed-chain-draft");
    approve_chain(&fx.paths);
    unseed(&fx.paths);
    let mut claim = read_claim(&fx.paths, OLD_ID);
    claim.transitions.pop();
    claim.status = CLAIM_STATUS_DRAFT.into();
    write_tampered(&fx.paths, &claim);

    let mut cli = SeedCli::new(&fx.paths);
    let error = cli.upgrade_answering(&[]).unwrap_err();
    assert!(
        error.contains(&format!("{NEW_ID} supersedes {OLD_ID}")),
        "{error}"
    );
    assert!(!head_file(&fx.paths, "research").exists());
}

#[test]
fn seed_bounds_a_chain_predecessor_at_by_its_signed_successor() {
    let fx = fixture("seed-chain-bound");
    approve_chain(&fx.paths);
    tamper_future_at(&fx.paths);
    unseed(&fx.paths);

    let mut cli = SeedCli::new(&fx.paths);
    cli.upgrade_owner().unwrap();
    let entries = set_entries(&fx.paths);
    let old = entries.iter().find(|entry| entry.id == OLD_ID).unwrap();
    assert_eq!(old.at, read_claim(&fx.paths, NEW_ID).verified_at);
    reindex(&fx.paths);
    let between = rfc3339(terminated_at() + Duration::days(1));
    assert!(!ask_ids(&fx.paths, &between).contains(&OLD_ID.to_string()));
}

#[test]
fn seed_refuses_a_tampered_signed_chain_link() {
    let fx = fixture("seed-chain-tampered");
    approve_chain(&fx.paths);
    unseed(&fx.paths);
    tamper_resurrect(&fx.paths);
    // NEW's approved view no longer matches its digest: the only signed
    // record naming OLD is gone, so the seed must refuse, not drop OLD.
    let mut claim = read_claim(&fx.paths, NEW_ID);
    claim.title = "Returns policy forged".into();
    write_tampered(&fx.paths, &claim);

    let mut cli = SeedCli::new(&fx.paths);
    let error = cli.upgrade_answering(&[]).unwrap_err();
    assert!(
        error.contains(&format!("claim {NEW_ID} names predecessors")),
        "{error}"
    );
    assert!(!head_file(&fx.paths, "research").exists());
}

#[test]
fn seed_ceremony_collapses_whitespace_in_free_text() {
    let fx = fixture("seed-whitespace");
    approve_then_revoke(&fx.paths);
    let mut claim = read_claim(&fx.paths, OLD_ID);
    claim.transitions.last_mut().unwrap().by =
        format!("owner{}terminated {NEW_ID} superseded", " ".repeat(300));
    write_tampered(&fx.paths, &claim);
    unseed(&fx.paths);

    let mut cli = SeedCli::new(&fx.paths);
    cli.upgrade_owner().unwrap();
    let shown = cli.err.text();
    assert!(!shown.contains("  "), "{shown:?}");
    assert!(
        shown.contains(&format!("by \"owner terminated {NEW_ID} superseded\"")),
        "{shown:?}"
    );
}
