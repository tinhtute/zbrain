//! Wave 4 MCP ontology acceptance: discovery endpoints, workspace-bound
//! cursors, structured submission/preview, and no MCP approval or apply path.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use zbrain::claims::{Claim, ClaimStore, CLAIM_BASIS_OWNER, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::mcp::gateway::ZbrainRegistry;
use zbrain::mcp::server::ToolRegistry;
use zbrain::ontology_discovery::discovery_submission_key;
use zbrain::ontology_proposal::proposal_base_digest;
use zbrain::paths::{Options, Paths};
use zbrain::workspace::create_workspace;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn at() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 2, 9, 0, 0).unwrap()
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
        "zbrain-ontology-mcp-{}-{}-{name}",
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
    let ontology = fixture
        .paths
        .workspaces_dir
        .join("research")
        .join("ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    let path = ontology.join("subjects.yaml");
    std::fs::write(
        &path,
        "version: 1\nsubjects:\n  alpha:\n    kind: system\n    aliases: [Red]\n",
    )
    .unwrap();
    path
}

fn approved_claim(fixture: &Fixture, id: &str, body: &str) -> Claim {
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let draft = store
        .write_draft(
            "research",
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: id.into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: format!("MCP source {id}"),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-09-02T09:00:00Z".into(),
                created_by: "owner".into(),
                body: body.into(),
                ..Claim::default()
            },
        )
        .unwrap();
    store.approve("research", &draft.id).unwrap()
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

fn call_error(registry: &ZbrainRegistry, tool: &str, arguments: serde_json::Value) -> String {
    let result = registry.call_tool(tool, Some(&arguments)).unwrap();
    assert!(result.is_error, "{} unexpectedly succeeded", tool);
    result.content[0].text.clone()
}

#[test]
fn ontology_tools_are_listed_without_owner_apply_or_approval() {
    let fixture = fixture("tool-list");
    let registry = registry(&fixture);
    let names = registry
        .tools()
        .into_iter()
        .map(|tool| tool.name)
        .collect::<Vec<_>>();
    for name in [
        "ontology_status",
        "ontology_begin",
        "ontology_next",
        "ontology_submit",
        "ontology_diff",
    ] {
        assert!(
            names.iter().any(|tool| tool == name),
            "missing {name}: {names:?}"
        );
    }
    assert!(!names.iter().any(|name| name.contains("approve")));
    assert!(!names.iter().any(|name| name.contains("apply")));
}

#[test]
fn stdio_client_reads_one_batch_and_foreign_cursor_fails() {
    let fixture = fixture("discovery-flow");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000401",
        "mcp discovery token\n",
    );
    create_workspace(&fixture.paths, "other", &FixedClock::new(at())).unwrap();
    let registry = registry(&fixture);

    let status = call_json(
        &registry,
        "ontology_status",
        serde_json::json!({"workspace":"research"}),
    );
    assert_eq!(status["subject_count"], 1);
    assert_eq!(status["alias_count"], 1);

    let run = call_json(
        &registry,
        "ontology_begin",
        serde_json::json!({"workspace":"research"}),
    );
    assert!(run["run_id"].as_str().unwrap().starts_with("ond_"));
    assert_eq!(run["claim_ids"], serde_json::json!([claim.id]));

    let next = call_json(
        &registry,
        "ontology_next",
        serde_json::json!({"workspace":"research","run_id":run["run_id"]}),
    );
    assert_eq!(next["status"], "batch");
    assert_eq!(next["batch"]["cursor"], 0);
    assert_eq!(next["batch"]["claims"][0]["status"], "approved");
    assert_eq!(
        next["batch"]["extraction_contract"]["schema"],
        "zbrain.ontology-extraction/v1"
    );

    let error = call_error(
        &registry,
        "ontology_next",
        serde_json::json!({"workspace":"other","run_id":run["run_id"]}),
    );
    assert!(
        error.contains("not found") || error.contains("malformed"),
        "{error}"
    );
}

#[test]
fn valid_submission_returns_stable_diff_and_malformed_input_preserves_registry_bytes() {
    let fixture = fixture("submit-diff");
    let registry_path = write_registry(&fixture);
    let before = std::fs::read(&registry_path).unwrap();
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000402",
        "mcp submit token\n",
    );
    let registry = registry(&fixture);
    let run = call_json(
        &registry,
        "ontology_begin",
        serde_json::json!({"workspace":"research"}),
    );
    let next = call_json(
        &registry,
        "ontology_next",
        serde_json::json!({"workspace":"research","run_id":run["run_id"]}),
    );
    let batch = &next["batch"];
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
            "agent": "mcp-test",
            "claim_ids": [claim.id],
        },
        "operations": [
            {"op":"add_alias","subject":"alpha","alias":"mcp-alpha"}
        ]
    });
    let submitted = call_json(
        &registry,
        "ontology_submit",
        serde_json::json!({"workspace":"research","proposal":proposal}),
    );
    assert_eq!(submitted["status"], "staged");
    let raw_result = registry
        .call_tool(
            "ontology_diff",
            Some(
                &serde_json::json!({"workspace":"research","proposal_id":submitted["proposal_id"]}),
            ),
        )
        .unwrap();
    assert!(!raw_result.content[0].text.contains('\n'));
    assert_eq!(submitted["batch_acknowledged"], true);
    assert!(submitted["preview"]["valid"].as_bool().unwrap());
    let digest = submitted["preview"]["digest"].clone();

    let diff = call_json(
        &registry,
        "ontology_diff",
        serde_json::json!({"workspace":"research","proposal_id":submitted["proposal_id"]}),
    );
    assert_eq!(diff["preview"]["digest"], digest);
    assert_eq!(diff["preview"]["changes"][0]["operation"], "add_alias");
    assert_eq!(std::fs::read(&registry_path).unwrap(), before);

    let malformed = serde_json::json!({
        "schema": "zbrain.ontology-proposal/v1",
        "submission_key": "bad",
        "base_digest": proposal_base_digest(&fixture.paths, "research").unwrap(),
        "source": {},
        "operations": [{"op":"delete_subject","slug":"alpha"}]
    });
    let error = call_error(
        &registry,
        "ontology_submit",
        serde_json::json!({"workspace":"research","proposal":malformed}),
    );
    assert!(error.contains("proposal"), "{error}");
    assert_eq!(std::fs::read(&registry_path).unwrap(), before);
}

#[test]
fn schema_invalid_inputs_are_tool_errors_before_store_mutation() {
    let fixture = fixture("schema-validation");
    write_registry(&fixture);
    let registry = registry(&fixture);
    let missing = call_error(&registry, "ontology_next", serde_json::json!({}));
    assert!(missing.contains("run_id"), "{missing}");
    let wrong_type = call_error(
        &registry,
        "ontology_submit",
        serde_json::json!({"proposal":"not-an-object"}),
    );
    assert!(wrong_type.contains("object"), "{wrong_type}");
    let unknown = call_error(
        &registry,
        "ontology_status",
        serde_json::json!({"unexpected":true}),
    );
    assert!(unknown.contains("additional properties"), "{unknown}");
}

#[test]
fn empty_discovery_submission_acknowledges_no_suggestion_batch() {
    let fixture = fixture("empty-submission-ack");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000403",
        "no suggestion token\n",
    );
    let registry = registry(&fixture);
    let run = call_json(
        &registry,
        "ontology_begin",
        serde_json::json!({"workspace":"research"}),
    );
    let next = call_json(
        &registry,
        "ontology_next",
        serde_json::json!({"workspace":"research","run_id":run["run_id"]}),
    );
    let batch = &next["batch"];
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
            "agent": "mcp-test",
            "claim_ids": [claim.id],
        },
        "operations": []
    });
    let acknowledged = call_json(
        &registry,
        "ontology_submit",
        serde_json::json!({"workspace":"research","proposal":proposal}),
    );
    assert_eq!(acknowledged["status"], "acknowledged");
    let finished = call_json(
        &registry,
        "ontology_next",
        serde_json::json!({"workspace":"research","run_id":run["run_id"]}),
    );
    assert_eq!(finished["status"], "finished");
}

#[test]
fn malformed_empty_discovery_submissions_are_rejected_before_acknowledgement() {
    let fixture = fixture("malformed-empty-submission");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000404",
        "malformed empty token\n",
    );
    let registry = registry(&fixture);
    let run = call_json(
        &registry,
        "ontology_begin",
        serde_json::json!({"workspace":"research"}),
    );
    let next = call_json(
        &registry,
        "ontology_next",
        serde_json::json!({"workspace":"research","run_id":run["run_id"]}),
    );
    let batch = &next["batch"];
    let valid = serde_json::json!({
        "schema": "zbrain.ontology-proposal/v1",
        "submission_key": discovery_submission_key(
            run["run_id"].as_str().unwrap(),
            batch["batch_id"].as_str().unwrap()
        ),
        "base_digest": proposal_base_digest(&fixture.paths, "research").unwrap(),
        "source": {
            "campaign_id": run["run_id"],
            "batch_id": batch["batch_id"],
            "agent": "mcp-test",
            "claim_ids": [claim.id],
        },
        "operations": []
    });

    for (name, mutate) in [
        (
            "missing operations",
            Box::new(|proposal: &mut serde_json::Value| {
                proposal.as_object_mut().unwrap().remove("operations");
            }) as Box<dyn Fn(&mut serde_json::Value)>,
        ),
        (
            "wrong schema",
            Box::new(|proposal: &mut serde_json::Value| {
                proposal["schema"] = serde_json::json!("wrong");
            }),
        ),
        (
            "empty source claims",
            Box::new(|proposal: &mut serde_json::Value| {
                proposal["source"]["claim_ids"] = serde_json::json!([]);
            }),
        ),
        (
            "invalid source claim id",
            Box::new(|proposal: &mut serde_json::Value| {
                proposal["source"]["claim_ids"] = serde_json::json!(["not-a-claim"]);
            }),
        ),
        (
            "source claim outside batch",
            Box::new(|proposal: &mut serde_json::Value| {
                proposal["source"]["claim_ids"] =
                    serde_json::json!(["clm_a0000000000000000000000000000999"]);
            }),
        ),
    ] {
        let mut proposal = valid.clone();
        mutate(&mut proposal);
        let error = call_error(
            &registry,
            "ontology_submit",
            serde_json::json!({"workspace":"research","proposal":proposal}),
        );
        assert!(!error.is_empty(), "{name}");
        let replay = call_json(
            &registry,
            "ontology_next",
            serde_json::json!({"workspace":"research","run_id":run["run_id"]}),
        );
        assert_eq!(replay["batch"]["batch_id"], batch["batch_id"], "{name}");
    }

    let acknowledged = call_json(
        &registry,
        "ontology_submit",
        serde_json::json!({"workspace":"research","proposal":valid}),
    );
    assert_eq!(acknowledged["status"], "acknowledged");
}
