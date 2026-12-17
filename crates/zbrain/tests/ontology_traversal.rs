//! ONT-21 bounded ontology traversal and opt-in trusted retrieval expansion.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use zbrain::claims::{Claim, ClaimStore, CLAIM_BASIS_OWNER, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::index::IndexStore;
use zbrain::mcp::gateway::ZbrainRegistry;
use zbrain::mcp::server::ToolRegistry;
use zbrain::paths::{Options, Paths};
use zbrain::query::{trusted_query, TrustedQueryOptions, QUERY_STATUS_GAP, QUERY_STATUS_READY};
use zbrain::workspace::create_workspace;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn at() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 2, 9, 0, 0).unwrap()
}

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
    let dir = std::env::temp_dir().join(format!(
        "zbrain-ontology-traversal-{}-{}-{name}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut paths = Paths::resolve(Options {
        cwd: Some(dir.join("project")),
        home_dir: Some(dir.clone()),
        runtime_dir: Some(dir.join("runtime")),
    })
    .unwrap();
    paths.key_dir = dir.join("xdg/zbrain-keys");
    ensure_config(&paths.config_file).unwrap();
    zbrain::assets::extract_bundled_assets(&paths).unwrap();
    create_workspace(&paths, "research", &FixedClock::new(at())).unwrap();
    zbrain::signing::KeyStore::init(&paths, at()).unwrap();
    Fixture { dir, paths }
}

fn write_subjects(fixture: &Fixture) {
    write_subjects_for(fixture, "research");
}

fn write_subjects_for(fixture: &Fixture, workspace: &str) {
    let dir = fixture
        .paths
        .workspaces_dir
        .join(workspace)
        .join("ontology");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("subjects.yaml"),
        r#"version: 1
subjects:
  root-system:
    kind: system
    aliases: ["Root Hub"]
  middle-system:
    kind: component
    part_of: [root-system]
  leaf-system:
    kind: component
    part_of: [middle-system]
  far-system:
    kind: component
    part_of: [leaf-system]
  query-root:
    kind: system
    aliases: ["Query Portal", "++"]
  query-child:
    kind: component
    part_of: [query-root]
  cycle-a:
    kind: concept
    depends_on: [cycle-b]
  cycle-b:
    kind: concept
    depends_on: [cycle-a]
"#,
    )
    .unwrap();
}

fn draft(id: &str, title: &str, body: &str, about: &[&str], stale_after: &str) -> Claim {
    Claim {
        claim_type: OKF_CLAIM_TYPE.into(),
        id: id.into(),
        tier: "projects".into(),
        status: CLAIM_STATUS_DRAFT.into(),
        title: title.into(),
        basis: CLAIM_BASIS_OWNER.into(),
        created_at: "2026-08-02T09:00:00Z".into(),
        created_by: "owner".into(),
        stale_after: stale_after.into(),
        body: format!("{body}\n"),
        about: about.iter().map(|value| value.to_string()).collect(),
        ..Claim::default()
    }
}

fn approve(fixture: &Fixture, claim: Claim) -> Claim {
    approve_in(fixture, "research", claim)
}

fn approve_in(fixture: &Fixture, workspace: &str, claim: Claim) -> Claim {
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let draft = store.write_draft(workspace, claim).unwrap();
    store.approve(workspace, &draft.id).unwrap()
}

fn reindex(fixture: &Fixture) {
    reindex_workspace(fixture, "research");
}

fn reindex_workspace(fixture: &Fixture, workspace: &str) {
    IndexStore::new(fixture.paths.clone())
        .rebuild(workspace)
        .unwrap();
}

fn ask(fixture: &Fixture, query: &str, ontology: bool) -> zbrain::query::TrustedQueryResponse {
    trusted_query(
        &fixture.paths,
        TrustedQueryOptions {
            workspace: "research".into(),
            query: query.into(),
            limit: 10,
            ontology,
            ..TrustedQueryOptions::default()
        },
    )
    .unwrap()
}

fn ids(response: &zbrain::query::TrustedQueryResponse) -> Vec<String> {
    response
        .claims
        .as_ref()
        .unwrap()
        .iter()
        .map(|claim| claim.id.clone())
        .collect()
}

fn two_hop_fixture(name: &str) -> Fixture {
    let fixture = fixture(name);
    write_subjects(&fixture);
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000101",
            "Direct Root",
            "needle direct fact",
            &["root-system"],
            "",
        ),
    );
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000102",
            "Middle Fact",
            "middle fact without the query token",
            &["middle-system"],
            "",
        ),
    );
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000103",
            "Leaf Fact",
            "leaf fact without the query token",
            &["leaf-system"],
            "",
        ),
    );
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000104",
            "Far Fact",
            "far fact outside bounded depth",
            &["far-system"],
            "",
        ),
    );
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000105",
            "Stale Middle",
            "stale middle fact",
            &["middle-system"],
            "2026-08-01T00:00:00Z",
        ),
    );
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000107",
            "Query Child Fact",
            "child fact reachable only through the query seed",
            &["query-child"],
            "",
        ),
    );
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    store
        .write_draft(
            "research",
            draft(
                "clm_a0000000000000000000000000000106",
                "Draft Middle",
                "draft middle fact",
                &["middle-system"],
                "",
            ),
        )
        .unwrap();
    reindex(&fixture);
    fixture
}

#[test]
fn two_hop_expansion_is_bounded_verified_stable_and_deduplicated() {
    let fixture = two_hop_fixture("two-hop");
    let plain = ask(&fixture, "needle", false);
    assert_eq!(plain.status, QUERY_STATUS_READY);
    assert_eq!(ids(&plain), ["clm_a0000000000000000000000000000101"]);
    assert!(plain.ontology.is_none());

    let expanded = ask(&fixture, "needle", true);
    assert_eq!(expanded.status, QUERY_STATUS_READY);
    assert_eq!(
        ids(&expanded),
        [
            "clm_a0000000000000000000000000000101",
            "clm_a0000000000000000000000000000102",
            "clm_a0000000000000000000000000000103",
        ]
    );
    let metadata = expanded.ontology.as_ref().unwrap();
    assert_eq!(metadata.max_depth, 2);
    assert_eq!(
        metadata.workspaces[0].seed_subjects,
        vec!["root-system".to_string()]
    );
    assert_eq!(
        metadata.expanded_claim_ids,
        vec![
            "clm_a0000000000000000000000000000102".to_string(),
            "clm_a0000000000000000000000000000103".to_string(),
        ]
    );
    assert!(!ids(&expanded).contains(&"clm_a0000000000000000000000000000104".to_string()));
    assert!(!ids(&expanded).contains(&"clm_a0000000000000000000000000000105".to_string()));
    assert!(!ids(&expanded).contains(&"clm_a0000000000000000000000000000106".to_string()));
}

#[test]
fn query_subject_alias_can_seed_expansion_without_a_direct_hit() {
    let fixture = two_hop_fixture("alias-seed");
    let response = ask(&fixture, "root hub architecture", true);
    assert_eq!(response.status, QUERY_STATUS_READY);
    assert_eq!(
        ids(&response),
        [
            "clm_a0000000000000000000000000000101",
            "clm_a0000000000000000000000000000102",
            "clm_a0000000000000000000000000000103",
        ]
    );
    assert_eq!(
        response.ontology.as_ref().unwrap().workspaces[0].seed_subjects,
        vec!["root-system".to_string()]
    );
}

#[test]
fn query_subject_seed_does_not_depend_on_a_direct_claim_hit() {
    let fixture = two_hop_fixture("query-seed");
    let plain = ask(&fixture, "query portal", false);
    assert_eq!(plain.status, QUERY_STATUS_GAP);

    let expanded = ask(&fixture, "query portal", true);
    assert_eq!(expanded.status, QUERY_STATUS_READY);
    assert_eq!(ids(&expanded), ["clm_a0000000000000000000000000000107"]);
    assert_eq!(
        expanded.ontology.as_ref().unwrap().workspaces[0].seed_subjects,
        vec!["query-root".to_string()]
    );
}

#[test]
fn punctuation_only_alias_can_seed_ontology_expansion() {
    let fixture = two_hop_fixture("punctuation-seed");
    let lexical = trusted_query(
        &fixture.paths,
        TrustedQueryOptions {
            workspace: "research".into(),
            query: "++".into(),
            limit: 10,
            ..TrustedQueryOptions::default()
        },
    );
    assert!(lexical.is_err());

    let expanded = ask(&fixture, "++", true);
    assert_eq!(expanded.status, QUERY_STATUS_READY);
    assert_eq!(ids(&expanded), ["clm_a0000000000000000000000000000107"]);
    assert_eq!(
        expanded.ontology.as_ref().unwrap().workspaces[0].seed_subjects,
        vec!["query-root".to_string()]
    );
}

#[test]
fn unknown_subject_returns_no_matches_and_cycles_terminate() {
    let fixture = two_hop_fixture("unknown-cycle");
    let response = ask(&fixture, "unknown subject", true);
    assert_eq!(response.status, QUERY_STATUS_GAP);
    assert_eq!(
        response.ontology.as_ref().unwrap().expanded_claim_ids,
        Vec::<String>::new()
    );

    let cyclic = ask(&fixture, "cycle a", true);
    assert_eq!(cyclic.status, QUERY_STATUS_GAP);
    assert_eq!(
        cyclic.ontology.as_ref().unwrap().workspaces[0].seed_subjects,
        vec!["cycle-a".to_string()]
    );
}

#[test]
fn cli_and_memory_ask_expose_ontology_only_when_opted_in() {
    let fixture = two_hop_fixture("surfaces");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_zbrain"))
        .args(["ask", "--workspace", "research", "--ontology", "needle"])
        .env("ZBRAIN_HOME", fixture.paths.runtime_dir.clone())
        .env("XDG_CONFIG_HOME", fixture.dir.join("xdg"))
        .env("HOME", fixture.dir.clone())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cli ask failed: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let cli: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cli["status"], "ready");
    assert_eq!(
        cli["ontology"]["expanded_claim_ids"],
        serde_json::json!([
            "clm_a0000000000000000000000000000102",
            "clm_a0000000000000000000000000000103"
        ])
    );

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_zbrain"))
        .args(["ask", "--workspace", "research", "needle"])
        .env("ZBRAIN_HOME", fixture.paths.runtime_dir.clone())
        .env("XDG_CONFIG_HOME", fixture.dir.join("xdg"))
        .env("HOME", fixture.dir.clone())
        .output()
        .unwrap();
    assert!(output.status.success());
    let cli: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(cli.get("ontology").is_none());

    let registry = ZbrainRegistry::new(fixture.paths.clone(), Box::new(FixedClock::new(at())));
    let result = registry
        .call_tool(
            "memory_ask",
            Some(&serde_json::json!({
                "workspace": "research",
                "query": "needle",
                "ontology": true
            })),
        )
        .unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    let mcp: serde_json::Value = serde_json::from_str(&result.content[0].text).unwrap();
    assert_eq!(mcp["status"], "ready");
    assert_eq!(
        mcp["ontology"]["expanded_claim_ids"],
        serde_json::json!([
            "clm_a0000000000000000000000000000102",
            "clm_a0000000000000000000000000000103"
        ])
    );
}

#[test]
fn stale_direct_hit_does_not_seed_expansion() {
    let fixture = fixture("stale-direct");
    write_subjects(&fixture);
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000100",
            "Stale Direct",
            "townhall lexical hit",
            &["root-system"],
            "2026-08-01T00:00:00Z",
        ),
    );
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000101",
            "Current Neighbor",
            "neighbor without the query token",
            &["middle-system"],
            "",
        ),
    );
    reindex(&fixture);

    let response = ask(&fixture, "townhall", true);
    assert_eq!(response.status, QUERY_STATUS_GAP);
    assert_eq!(
        response.ontology.as_ref().unwrap().expanded_claim_ids,
        Vec::<String>::new()
    );
}

#[test]
fn stale_candidates_do_not_consume_expansion_budget() {
    let fixture = fixture("stale-crowdout");
    write_subjects(&fixture);
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000100",
            "Direct Root",
            "townhall direct fact",
            &["root-system"],
            "",
        ),
    );
    for index in 0..10 {
        approve(
            &fixture,
            draft(
                &format!("clm_a{:031x}", 0x200 + index),
                "Stale Neighbor",
                "stale neighbor fact",
                &["middle-system"],
                "2026-08-01T00:00:00Z",
            ),
        );
    }
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000210",
            "Current Neighbor",
            "current neighbor fact",
            &["middle-system"],
            "",
        ),
    );
    reindex(&fixture);

    let response = ask(&fixture, "townhall", true);
    assert_eq!(response.status, QUERY_STATUS_READY);
    assert_eq!(
        ids(&response),
        [
            "clm_a0000000000000000000000000000100",
            "clm_a0000000000000000000000000000210",
        ]
    );
}

fn ontology_response(fixture: &Fixture, limit: i64) -> zbrain::query::TrustedQueryResponse {
    trusted_query(
        &fixture.paths,
        TrustedQueryOptions {
            workspace: "research".into(),
            includes: vec!["other".into()],
            query: "beacon".into(),
            limit,
            ontology: true,
            ..TrustedQueryOptions::default()
        },
    )
    .unwrap()
}

#[test]
fn ontology_limit_and_depth_order_are_global_across_includes() {
    let fixture = fixture("global-limit");
    create_workspace(&fixture.paths, "other", &FixedClock::new(at())).unwrap();
    write_subjects_for(&fixture, "research");
    write_subjects_for(&fixture, "other");
    approve_in(
        &fixture,
        "research",
        draft(
            "clm_a0000000000000000000000000000301",
            "Research Direct",
            "beacon research direct",
            &["root-system"],
            "",
        ),
    );
    approve_in(
        &fixture,
        "other",
        draft(
            "clm_a0000000000000000000000000000401",
            "Other Direct",
            "beacon other direct",
            &["root-system"],
            "",
        ),
    );
    for index in 0..9 {
        approve_in(
            &fixture,
            "other",
            draft(
                &format!("clm_a{:031x}", 0x500 + index),
                "Other Neighbor",
                "other depth-one neighbor",
                &["middle-system"],
                "",
            ),
        );
    }
    approve_in(
        &fixture,
        "research",
        draft(
            "clm_a0000000000000000000000000000302",
            "Research Leaf",
            "research depth-two neighbor",
            &["leaf-system"],
            "",
        ),
    );
    reindex_workspace(&fixture, "research");
    reindex_workspace(&fixture, "other");

    let response = ontology_response(&fixture, 10);
    assert_eq!(response.status, QUERY_STATUS_READY);
    let result_ids = ids(&response);
    assert_eq!(result_ids.len(), 10);
    assert!(!result_ids.contains(&"clm_a0000000000000000000000000000302".to_string()));
    assert_eq!(
        response.ontology.as_ref().unwrap().expanded_claim_ids.len(),
        8
    );

    let limited = ontology_response(&fixture, 12);
    let limited_ids = ids(&limited);
    assert_eq!(limited_ids.len(), 12);
    assert_eq!(
        limited_ids.last().unwrap(),
        "clm_a0000000000000000000000000000302"
    );
}

#[test]
fn symlinked_registry_is_ignored_consistently_by_retrieval_and_mcp() {
    let fixture = fixture("symlinked-registry");
    let target = fixture.paths.workspaces_dir.join("subjects-elsewhere.yaml");
    std::fs::write(
        &target,
        "version: 1\nsubjects:\n  tide-gauge:\n    kind: system\n    aliases: [harbor]\n",
    )
    .unwrap();
    let dir = fixture.paths.workspaces_dir.join("research/ontology");
    std::fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(&target, dir.join("subjects.yaml")).unwrap();
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000301",
            "Sensor Calibration",
            "sensor calibration drifts",
            &["tide-gauge"],
            "",
        ),
    );
    reindex(&fixture);

    let response = ask(&fixture, "sensor", true);
    assert_eq!(response.status, QUERY_STATUS_READY);
    assert_eq!(ids(&response), ["clm_a0000000000000000000000000000301"]);
    assert_eq!(
        response.ontology.as_ref().unwrap().expanded_claim_ids,
        Vec::<String>::new()
    );

    let registry = ZbrainRegistry::new(fixture.paths.clone(), Box::new(FixedClock::new(at())));
    let result = registry
        .call_tool(
            "ontology_query",
            Some(&serde_json::json!({"workspace":"research","subject":"harbor"})),
        )
        .unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    let mcp: serde_json::Value = serde_json::from_str(&result.content[0].text).unwrap();
    assert_eq!(mcp["matches"], serde_json::json!([]));
}

#[test]
fn temporal_ontology_expansion_reaches_claims_terminal_only_now() {
    let fixture = two_hop_fixture("temporal-terminal");
    let claim_id = "clm_a0000000000000000000000000000107";
    zbrain::termination::create_empty_head(
        &zbrain::signing::KeyStore::open(&fixture.paths).unwrap(),
        &fixture.paths.runtime_dir,
        "research",
        &fixture.paths.workspaces_dir.join("research"),
        at(),
    )
    .unwrap();
    let later = Utc.with_ymd_and_hms(2026, 8, 3, 9, 0, 0).unwrap();
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(later)));
    store
        .revoke("research", claim_id, "superseded by operations")
        .unwrap();
    reindex(&fixture);

    let response = trusted_query(
        &fixture.paths,
        TrustedQueryOptions {
            workspace: "research".into(),
            query: "query portal".into(),
            limit: 10,
            ontology: true,
            as_of: "2026-08-02T12:00:00Z".into(),
            ..TrustedQueryOptions::default()
        },
    )
    .unwrap();
    assert_eq!(response.status, QUERY_STATUS_READY);
    assert_eq!(ids(&response), [claim_id]);

    let current = ask(&fixture, "query portal", true);
    assert_eq!(current.status, QUERY_STATUS_GAP);
}

#[test]
fn invalid_queries_do_not_fall_through_to_ontology_expansion() {
    let fixture = two_hop_fixture("invalid-query");
    let ledger = fixture
        .paths
        .workspaces_dir
        .join("research/.zbrain/gap-ledger.jsonl");
    let before = std::fs::read(&ledger).unwrap_or_default();
    for query in ["", "   ", "\"unclosed", "near"] {
        assert!(
            trusted_query(
                &fixture.paths,
                TrustedQueryOptions {
                    workspace: "research".into(),
                    query: query.into(),
                    limit: 10,
                    ontology: true,
                    ..TrustedQueryOptions::default()
                },
            )
            .is_err(),
            "{query:?} unexpectedly accepted"
        );
    }
    assert_eq!(std::fs::read(&ledger).unwrap_or_default(), before);
}

#[test]
fn quoted_near_and_symbol_queries_still_use_direct_lexical_matches() {
    let fixture = fixture("quoted-lexical");
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000302",
            "Quoted Lexical Fact",
            "🧪 near miss lexical token",
            &[],
            "",
        ),
    );
    reindex(&fixture);
    for query in ["\"near miss\"", "\"🧪\""] {
        let response = trusted_query(
            &fixture.paths,
            TrustedQueryOptions {
                workspace: "research".into(),
                query: query.into(),
                limit: 10,
                ontology: true,
                ..TrustedQueryOptions::default()
            },
        )
        .unwrap_or_else(|err| panic!("{query:?} failed: {err}"));
        assert_eq!(
            response.status, QUERY_STATUS_READY,
            "{query:?}: {response:?}"
        );
        assert_eq!(ids(&response), ["clm_a0000000000000000000000000000302"]);
    }
}
