//! Wave 7 end-to-end Auto Ontology acceptance and synthetic regression fixtures.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use zbrain::claims::{Claim, ClaimStore, CLAIM_BASIS_EVIDENCE, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::evidence::EvidenceStore;
use zbrain::mcp::gateway::ZbrainRegistry;
use zbrain::mcp::server::ToolRegistry;
use zbrain::ontology::Registry;
use zbrain::ontology_apply::OntologyApplyStore;
use zbrain::ontology_discovery::discovery_submission_key;
use zbrain::ontology_proposal::{
    proposal_base_digest, ProposalStore, PROPOSAL_STATUS_APPLIED, PROPOSAL_STATUS_ROLLED_BACK,
};
use zbrain::paths::{Options, Paths};
use zbrain::query::{trusted_query, TrustedQueryOptions};
use zbrain::workspace::create_workspace;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn at() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 4, 9, 0, 0).unwrap()
}

fn historical_at() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 9, 0, 0).unwrap()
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
        "zbrain-ontology-acceptance-{}-{}-{name}",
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
    zbrain::signing::KeyStore::init(&paths, at()).unwrap();
    create_workspace(&paths, "research", &FixedClock::new(at())).unwrap();
    Fixture { dir, paths }
}

fn registry(fixture: &Fixture) -> ZbrainRegistry {
    ZbrainRegistry::new(fixture.paths.clone(), Box::new(FixedClock::new(at())))
}

fn write_registry(fixture: &Fixture) -> PathBuf {
    let ontology = fixture.paths.workspaces_dir.join("research/ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    let path = ontology.join("subjects.yaml");
    std::fs::write(
        &path,
        "version: 1\nsubjects:\n  alpha:\n    kind: system\n    aliases: [Red, Crimson]\n",
    )
    .unwrap();
    path
}

fn write_claim_at(
    fixture: &Fixture,
    id: &str,
    body: &str,
    evidence_id: &str,
    supersedes: Vec<String>,
    clock_at: DateTime<Utc>,
) -> Claim {
    ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(clock_at)))
        .write_draft(
            "research",
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: id.into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: format!("Acceptance source {id}"),
                basis: CLAIM_BASIS_EVIDENCE.into(),
                created_at: zbrain::clock::rfc3339(clock_at),
                created_by: "owner".into(),
                evidence_ids: vec![evidence_id.into()],
                body: body.into(),
                supersedes,
                ..Claim::default()
            },
        )
        .unwrap()
}

fn write_claim(
    fixture: &Fixture,
    id: &str,
    body: &str,
    evidence_id: &str,
    supersedes: Vec<String>,
) -> Claim {
    write_claim_at(fixture, id, body, evidence_id, supersedes, at())
}

fn approved_claim_at(
    fixture: &Fixture,
    id: &str,
    body: &str,
    evidence_id: &str,
    clock_at: DateTime<Utc>,
) -> Claim {
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(clock_at)));
    let draft = write_claim_at(fixture, id, body, evidence_id, Vec::new(), clock_at);
    store.approve("research", &draft.id).unwrap()
}

fn approved_claim(fixture: &Fixture, id: &str, body: &str, evidence_id: &str) -> Claim {
    approved_claim_at(fixture, id, body, evidence_id, at())
}

fn call_json(
    registry: &ZbrainRegistry,
    tool: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    let result = registry.call_tool(tool, Some(&arguments)).unwrap();
    assert!(!result.is_error, "{}: {:?}", tool, result.content);
    serde_json::from_str(&result.content[0].text).unwrap()
}

fn ask(paths: &Paths, query: &str) -> zbrain::query::TrustedQueryResponse {
    trusted_query(
        paths,
        TrustedQueryOptions {
            workspace: "research".into(),
            query: query.into(),
            ..TrustedQueryOptions::default()
        },
    )
    .unwrap()
}

#[test]
fn auto_ontology_product_flow_end_to_end() {
    let fixture = fixture("product-flow");
    let registry_path = write_registry(&fixture);
    let registry_before = std::fs::read(&registry_path).unwrap();
    let source_path = fixture.dir.join("acceptance-source.txt");
    std::fs::write(&source_path, "synthetic ontology research source\n").unwrap();
    let evidence = EvidenceStore::new(fixture.paths.clone())
        .add_file(
            "research",
            &source_path,
            "file://acceptance-source.txt",
            "text/plain",
            &FixedClock::new(at()),
        )
        .unwrap();
    assert!(evidence.id.starts_with("evd_"));
    assert!(evidence.byte_length > 0);
    let historical = approved_claim_at(
        &fixture,
        "clm_a0000000000000000000000000000600",
        "historical ontology discovery token\n",
        &evidence.id,
        historical_at(),
    );
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000601",
        "end-to-end ontology discovery token\n",
        &evidence.id,
    );
    let draft = write_claim(
        &fixture,
        "clm_a0000000000000000000000000000602",
        "draft ontology discovery token\n",
        &evidence.id,
        Vec::new(),
    );
    let revoked = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000603",
        "revoked ontology discovery token\n",
        &evidence.id,
    );
    ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())))
        .revoke("research", &revoked.id, "withdrawn")
        .unwrap();
    let superseded = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000604",
        "superseded ontology discovery token\n",
        &evidence.id,
    );
    let replacement_draft = write_claim(
        &fixture,
        "clm_a0000000000000000000000000000605",
        "replacement ontology discovery token\n",
        &evidence.id,
        vec![superseded.id.clone()],
    );
    let replacement =
        ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())))
            .approve("research", &replacement_draft.id)
            .unwrap();
    assert_ne!(historical.verified_at, claim.verified_at);
    let mcp = registry(&fixture);

    let status = call_json(
        &mcp,
        "ontology_status",
        serde_json::json!({"workspace":"research"}),
    );
    assert_eq!(status["subject_count"], 1);
    assert_eq!(status["registry_problems"], serde_json::json!([]));

    let run = call_json(
        &mcp,
        "ontology_begin",
        serde_json::json!({"workspace":"research","batch_byte_limit":65536}),
    );
    let next = call_json(
        &mcp,
        "ontology_next",
        serde_json::json!({"workspace":"research","run_id":run["run_id"]}),
    );
    assert_eq!(next["status"], "batch");
    let batch = &next["batch"];
    let run_claim_ids = run["claim_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(run_claim_ids.len(), 3);
    for expected in [&historical.id, &claim.id, &replacement.id] {
        assert!(run_claim_ids.contains(&expected.as_str()));
    }
    for excluded in [&draft.id, &revoked.id, &superseded.id] {
        assert!(!run_claim_ids.contains(&excluded.as_str()));
    }
    let batch_claims = batch["claims"].as_array().unwrap();
    assert_eq!(batch_claims.len(), 3);
    assert!(batch_claims
        .iter()
        .any(|found| found["id"] == historical.id));
    assert!(batch_claims.iter().any(|found| found["id"] == claim.id));
    assert!(batch_claims
        .iter()
        .all(|found| found["status"] == "approved"));
    assert_eq!(
        batch["extraction_contract"]["schema"],
        "zbrain.ontology-extraction/v1"
    );

    let proposal = serde_json::json!({
        "schema": "zbrain.ontology-proposal/v1",
        "submission_key": discovery_submission_key(
            run["run_id"].as_str().unwrap(),
            batch["batch_id"].as_str().unwrap()
        ),
        "base_digest": proposal_base_digest(&fixture.paths, "research").unwrap(),
        "source": {
            "campaign_id": run["run_id"],
            "batch_id": batch["batch_id"],
            "agent": "external-extractor",
            "claim_ids": [claim.id],
        },
        "operations": [
            {"op":"add_subject","slug":"beta","kind":"component","aliases":["Blue","Azure"]},
            {"op":"add_relation","subject":"beta","relation":"part_of","target":"alpha"},
            {"op":"link_claim","claim_id":claim.id,"subject":"beta"}
        ]
    });
    let submitted = call_json(
        &mcp,
        "ontology_submit",
        serde_json::json!({"workspace":"research","proposal":proposal}),
    );
    assert_eq!(submitted["status"], "staged");
    assert_eq!(submitted["batch_acknowledged"], true);
    let proposal_id = submitted["proposal_id"].as_str().unwrap();
    let diff = call_json(
        &mcp,
        "ontology_diff",
        serde_json::json!({"workspace":"research","proposal_id":proposal_id}),
    );
    assert_eq!(diff["preview"]["valid"], true);
    assert_eq!(diff["preview"]["changes"].as_array().unwrap().len(), 5);

    let proposals = ProposalStore::new(fixture.paths.clone());
    let staged = proposals.read_proposal("research", proposal_id).unwrap();
    let owner = OntologyApplyStore::new(fixture.paths.clone());
    owner
        .approve_proposal("research", proposal_id, &staged.digest(), "owner")
        .unwrap();
    let applied = owner.apply_proposal("research", proposal_id).unwrap();
    assert_eq!(applied.status, PROPOSAL_STATUS_APPLIED);

    for alias in ["Blue", "Azure"] {
        let answer = ask(&fixture.paths, alias);
        assert_eq!(answer.status, "ready", "{answer:?}");
        assert!(answer
            .claims
            .as_ref()
            .unwrap()
            .iter()
            .any(|found| found.id == claim.id));
    }
    let scan = ClaimStore::new(fixture.paths.clone())
        .scan_workspace_trusted("research")
        .unwrap();
    assert!(
        scan.invalid.is_empty(),
        "invalid claims: {:?}",
        scan.invalid
    );
    let linked = scan
        .claims
        .iter()
        .find(|found| found.id == claim.id)
        .unwrap();
    assert_eq!(linked.about, vec!["beta".to_string()]);

    let rolled_back = owner.rollback_proposal("research", proposal_id).unwrap();
    assert_eq!(rolled_back.status, PROPOSAL_STATUS_ROLLED_BACK);
    assert_eq!(std::fs::read(&registry_path).unwrap(), registry_before);
    let scan = ClaimStore::new(fixture.paths.clone())
        .scan_workspace_trusted("research")
        .unwrap();
    assert!(
        scan.invalid.is_empty(),
        "invalid after rollback: {:?}",
        scan.invalid
    );
    let linked = scan
        .claims
        .iter()
        .find(|found| found.id == claim.id)
        .unwrap();
    assert!(linked.about.is_empty());
    for alias in ["Blue", "Azure"] {
        let gone = ask(&fixture.paths, alias);
        assert_eq!(gone.status, "gap", "{gone:?}");
    }
}

#[test]
fn empty_workspace_discovery_finishes_without_batches() {
    let fixture = fixture("empty-workspace");
    write_registry(&fixture);
    let mcp = registry(&fixture);
    let run = call_json(
        &mcp,
        "ontology_begin",
        serde_json::json!({"workspace":"research"}),
    );
    assert_eq!(run["claim_ids"], serde_json::json!([]));
    let next = call_json(
        &mcp,
        "ontology_next",
        serde_json::json!({"workspace":"research","run_id":run["run_id"]}),
    );
    assert_eq!(next["status"], "finished");
}

#[test]
fn committed_registry_fixtures_cover_v1_duplicates_malformed_and_cycles() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ontology");
    let v1 = Registry::parse(&std::fs::read(root.join("registry-v1.yaml")).unwrap());
    assert!(v1.problems.is_empty(), "{:?}", v1.problems);
    assert_eq!(v1.subjects.len(), 2);

    let duplicate = Registry::parse(&std::fs::read(root.join("duplicate-aliases.yaml")).unwrap());
    assert!(
        duplicate
            .problems
            .iter()
            .any(|problem| problem.contains("alias")),
        "{:?}",
        duplicate.problems
    );

    let malformed = Registry::parse(&std::fs::read(root.join("malformed.yaml")).unwrap());
    assert!(!malformed.problems.is_empty());

    let circular = Registry::parse(&std::fs::read(root.join("circular-part-of.yaml")).unwrap());
    assert!(
        circular
            .problems
            .iter()
            .any(|problem| problem.contains("cycle")),
        "{:?}",
        circular.problems
    );
}
