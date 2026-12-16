//! Wave 3 ontology discovery acceptance: verified snapshots, stable bounded
//! batches, extraction scope, checkpoint replay and source invalidation.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use zbrain::claims::{Claim, ClaimStore, CLAIM_BASIS_OWNER, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::ontology_discovery::{
    discovery_submission_key, extraction_contract, DiscoveryStore, DEFAULT_BATCH_BYTE_LIMIT,
    DISCOVERY_NEXT_BATCH, DISCOVERY_NEXT_FINISHED, DISCOVERY_NEXT_INVALIDATED,
    DISCOVERY_STATUS_INVALIDATED,
};
use zbrain::ontology_proposal::{
    proposal_base_digest, ProposalOperation, ProposalSource, ProposalStore, ProposalSubmission,
    PROPOSAL_SCHEMA_VERSION, STAGE_STATUS_REPLAYED, STAGE_STATUS_STAGED,
};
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
        "zbrain-ontology-discovery-{}-{}-{name}",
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

fn write_registry(fixture: &Fixture) {
    let ontology = fixture
        .paths
        .workspaces_dir
        .join("research")
        .join("ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    std::fs::write(
        ontology.join("subjects.yaml"),
        "version: 1\nsubjects:\n  alpha:\n    kind: system\n    aliases: [Alpha]\n",
    )
    .unwrap();
}

fn claim_store(fixture: &Fixture) -> ClaimStore {
    ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())))
}

fn write_claim(fixture: &Fixture, id: &str, body: String, supersedes: Vec<String>) -> Claim {
    claim_store(fixture)
        .write_draft(
            "research",
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: id.into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: format!("Discovery source {id}"),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-09-02T09:00:00Z".into(),
                created_by: "owner".into(),
                body,
                supersedes,
                ..Claim::default()
            },
        )
        .unwrap()
}

fn approved_claim(fixture: &Fixture, id: &str, body: String) -> Claim {
    let draft = write_claim(fixture, id, body, Vec::new());
    claim_store(fixture).approve("research", &draft.id).unwrap()
}

fn discovery(fixture: &Fixture) -> DiscoveryStore {
    DiscoveryStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())))
}

fn next_ids(batch: &zbrain::ontology_discovery::DiscoveryBatch) -> Vec<String> {
    batch.claims.iter().map(|claim| claim.id.clone()).collect()
}

#[test]
fn snapshot_contains_only_verified_approved_claims_with_bound_digests() {
    let fixture = fixture("approved-only");
    let approved = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000301",
        "approved discovery token\n".into(),
    );
    write_claim(
        &fixture,
        "clm_a0000000000000000000000000000302",
        "draft discovery token\n".into(),
        Vec::new(),
    );
    let revoked = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000303",
        "revoked discovery token\n".into(),
    );
    claim_store(&fixture)
        .revoke("research", &revoked.id, "withdrawn")
        .unwrap();
    let old = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000304",
        "old discovery token\n".into(),
    );
    let replacement = write_claim(
        &fixture,
        "clm_a0000000000000000000000000000305",
        "replacement discovery token\n".into(),
        vec![old.id.clone()],
    );
    claim_store(&fixture)
        .approve("research", &replacement.id)
        .unwrap();

    let store = discovery(&fixture);
    let run = store
        .begin_discovery("research", DEFAULT_BATCH_BYTE_LIMIT)
        .unwrap();
    assert_eq!(run.claim_ids, vec![approved.id, replacement.id]);
    let mut seen = Vec::new();
    loop {
        let next = store.next_batch("research", &run.run_id).unwrap();
        if next.status == DISCOVERY_NEXT_FINISHED {
            break;
        }
        let batch = next.batch.expect("batch status carries a batch");
        seen.extend(next_ids(&batch));
        for claim in &batch.claims {
            assert_eq!(claim.status, "approved");
            assert!(!claim.verified_digest.is_empty());
            assert_eq!(claim.content_digest.len(), 64);
        }
        store
            .acknowledge_batch("research", &run.run_id, &batch.batch_id, "")
            .unwrap();
    }
    assert_eq!(seen, run.claim_ids);
}

#[test]
fn batches_are_bounded_replayed_once_and_flag_oversized_records() {
    let fixture = fixture("bounded-batches");
    let first = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000311",
        format!("{}\n", "a".repeat(300)),
    );
    let second = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000312",
        format!("{}\n", "b".repeat(300)),
    );
    let oversized = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000313",
        format!("{}\n", "c".repeat(2048)),
    );
    let store = discovery(&fixture);
    let run = store.begin_discovery("research", 1024).unwrap();
    assert_eq!(run.claim_ids, vec![first.id, second.id, oversized.id]);

    let first_next = store.next_batch("research", &run.run_id).unwrap();
    assert_eq!(first_next.status, DISCOVERY_NEXT_BATCH);
    let first_batch = first_next.batch.clone().unwrap();
    assert_eq!(first_batch.claims.len(), 1);
    assert!(!first_batch.replayed);
    assert!(first_batch.byte_length <= 1024);

    let replay = store.next_batch("research", &run.run_id).unwrap();
    let replayed = replay.batch.unwrap();
    assert!(replayed.replayed);
    assert_eq!(replayed.batch_id, first_batch.batch_id);
    assert_eq!(next_ids(&replayed), next_ids(&first_batch));

    store
        .acknowledge_batch("research", &run.run_id, &first_batch.batch_id, "")
        .unwrap();
    let second_next = store.next_batch("research", &run.run_id).unwrap();
    let second_batch = second_next.batch.unwrap();
    assert_eq!(second_batch.cursor, 1);
    assert_eq!(second_batch.claims.len(), 1);
    store
        .acknowledge_batch("research", &run.run_id, &second_batch.batch_id, "")
        .unwrap();
    let third_next = store.next_batch("research", &run.run_id).unwrap();
    let third_batch = third_next.batch.unwrap();
    assert_eq!(third_batch.cursor, 2);
    assert!(third_batch.oversized);
    assert!(third_batch.claims[0].oversized);
    assert!(third_batch.claims[0].body.len() > 1024);
    store
        .acknowledge_batch("research", &run.run_id, &third_batch.batch_id, "")
        .unwrap();
    let finished = store.next_batch("research", &run.run_id).unwrap();
    assert_eq!(finished.status, DISCOVERY_NEXT_FINISHED);
}

#[test]
fn discovery_submission_is_source_bound_and_acknowledged_replay_is_one_proposal() {
    let fixture = fixture("source-bound-submit");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000321",
        format!("submit {}\n", "x".repeat(300)),
    );
    let outside = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000322",
        format!("outside {}\n", "y".repeat(300)),
    );
    let store = discovery(&fixture);
    let run = store.begin_discovery("research", 1024).unwrap();
    let next = store.next_batch("research", &run.run_id).unwrap();
    let batch = next.batch.unwrap();
    assert_eq!(next_ids(&batch), vec![claim.id.clone()]);

    let source = ProposalSource {
        campaign_id: run.run_id.clone(),
        batch_id: batch.batch_id.clone(),
        agent: "extractor".into(),
        claim_ids: vec![claim.id.clone()],
    };
    let input = ProposalSubmission {
        schema: PROPOSAL_SCHEMA_VERSION.into(),
        submission_key: discovery_submission_key(&run.run_id, &batch.batch_id),
        base_digest: proposal_base_digest(&fixture.paths, "research").unwrap(),
        source: source.clone(),
        operations: vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "discovery-alpha".into(),
        }],
    };
    let proposals = ProposalStore::new(fixture.paths.clone());
    let staged = proposals.stage_proposal("research", &input).unwrap();
    assert_eq!(staged.status, STAGE_STATUS_STAGED);

    let mut foreign = input.clone();
    foreign.submission_key = "foreign-source".into();
    foreign.source.claim_ids = vec![outside.id];
    let err = proposals.stage_proposal("research", &foreign).unwrap_err();
    assert!(err.to_string().contains("outside discovery batch"), "{err}");

    let mut unknown_run = input.clone();
    unknown_run.submission_key = "unknown-run".into();
    unknown_run.source.campaign_id = "ond_ffffffffffffffffffffffffffffffff".into();
    let err = proposals
        .stage_proposal("research", &unknown_run)
        .unwrap_err();
    assert!(
        err.to_string().contains("unknown proposal source campaign"),
        "{err}"
    );

    let mut wrong_key = input.clone();
    wrong_key.submission_key = "wrong-key".into();
    let wrong = proposals.stage_proposal("research", &wrong_key).unwrap();
    assert_eq!(wrong.status, STAGE_STATUS_STAGED);
    let err = store
        .acknowledge_batch("research", &run.run_id, &batch.batch_id, &wrong.proposal_id)
        .unwrap_err();
    assert!(err.to_string().contains("not keyed"), "{err}");

    store
        .acknowledge_batch(
            "research",
            &run.run_id,
            &batch.batch_id,
            &staged.proposal_id,
        )
        .unwrap();
    let ack_replay = store
        .acknowledge_batch(
            "research",
            &run.run_id,
            &batch.batch_id,
            &staged.proposal_id,
        )
        .unwrap();
    assert_eq!(ack_replay.batches[0].proposal_id, staged.proposal_id);
    let replay = proposals.stage_proposal("research", &input).unwrap();
    assert_eq!(replay.status, STAGE_STATUS_REPLAYED);
    assert_eq!(replay.proposal_id, staged.proposal_id);

    let mut post_ack = input.clone();
    post_ack.submission_key = "post-ack".into();
    let err = proposals.stage_proposal("research", &post_ack).unwrap_err();
    assert!(err.to_string().contains("already acknowledged"), "{err}");
}

#[test]
fn changing_any_source_input_invalidates_the_cursor_without_losing_history() {
    let fixture = fixture("source-invalidation");
    approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000331",
        "before invalidation token\n".into(),
    );
    let store = discovery(&fixture);
    let run = store
        .begin_discovery("research", DEFAULT_BATCH_BYTE_LIMIT)
        .unwrap();
    let next = store.next_batch("research", &run.run_id).unwrap();
    assert!(next.batch.is_some());

    approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000332",
        "after invalidation token\n".into(),
    );
    let invalidated = store.next_batch("research", &run.run_id).unwrap();
    assert_eq!(invalidated.status, DISCOVERY_NEXT_INVALIDATED);
    assert_eq!(invalidated.run.status, DISCOVERY_STATUS_INVALIDATED);
    assert_eq!(invalidated.run.batches.len(), 1);
    let persisted = store.read_run("research", &run.run_id).unwrap();
    assert_eq!(persisted.status, DISCOVERY_STATUS_INVALIDATED);
}

#[test]
fn extraction_contract_requires_batch_scope_and_supported_operations() {
    let contract = extraction_contract();
    assert_eq!(contract["schema"], "zbrain.ontology-extraction/v1");
    let instructions = contract["instructions"].as_array().unwrap();
    assert!(instructions.iter().any(|line| {
        line.as_str()
            .unwrap()
            .contains("Use only claim IDs present in this batch")
    }));
    assert!(instructions.iter().any(|line| {
        line.as_str()
            .unwrap()
            .contains("Preserve the batch as_of scope")
    }));
    for operation in ["add_subject", "add_alias", "add_relation", "link_claim"] {
        assert!(contract["operations"].get(operation).is_some());
    }
    assert!(contract["operations"].get("delete_subject").is_none());
    assert_eq!(
        contract["response_example"]["source"]["claim_ids"][0],
        "clm_<32 lowercase hex chars>"
    );
}

#[test]
fn malformed_or_cross_workspace_run_files_fail_closed() {
    let fixture = fixture("malformed-runs");
    approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000341",
        "malformed run token\n".into(),
    );
    create_workspace(&fixture.paths, "other", &FixedClock::new(at())).unwrap();
    let store = discovery(&fixture);
    let run = store
        .begin_discovery("research", DEFAULT_BATCH_BYTE_LIMIT)
        .unwrap();
    let path = fixture
        .paths
        .workspaces_dir
        .join("research/ontology/discovery")
        .join(format!("{}.json", run.run_id));
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    value["workspace"] = serde_json::json!("other");
    std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    let err = store.read_run("research", &run.run_id).unwrap_err();
    assert!(err.to_string().contains("malformed"), "{err}");
}

#[test]
fn out_of_batch_link_operations_are_rejected_even_when_workspace_claim_exists() {
    let fixture = fixture("out-of-batch-operation");
    write_registry(&fixture);
    let first = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000351",
        format!("first {}\n", "x".repeat(300)),
    );
    let second = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000352",
        format!("second {}\n", "y".repeat(300)),
    );
    let store = discovery(&fixture);
    let run = store.begin_discovery("research", 1024).unwrap();
    let batch = store
        .next_batch("research", &run.run_id)
        .unwrap()
        .batch
        .unwrap();
    assert_eq!(next_ids(&batch), vec![first.id.clone()]);
    let input = ProposalSubmission {
        schema: PROPOSAL_SCHEMA_VERSION.into(),
        submission_key: discovery_submission_key(&run.run_id, &batch.batch_id),
        base_digest: proposal_base_digest(&fixture.paths, "research").unwrap(),
        source: ProposalSource {
            campaign_id: run.run_id.clone(),
            batch_id: batch.batch_id.clone(),
            agent: "extractor".into(),
            claim_ids: vec![first.id.clone()],
        },
        operations: vec![ProposalOperation::LinkClaim {
            claim_id: second.id,
            subject: "alpha".into(),
        }],
    };
    let err = ProposalStore::new(fixture.paths.clone())
        .stage_proposal("research", &input)
        .unwrap_err();
    assert!(err.to_string().contains("not referenced"), "{err}");
}

#[test]
fn blank_acknowledgement_cannot_contradict_a_durable_proposal() {
    let fixture = fixture("blank-ack-conflict");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000353",
        "blank conflict token\n".into(),
    );
    let store = discovery(&fixture);
    let run = store
        .begin_discovery("research", DEFAULT_BATCH_BYTE_LIMIT)
        .unwrap();
    let batch = store
        .next_batch("research", &run.run_id)
        .unwrap()
        .batch
        .unwrap();
    let input = ProposalSubmission {
        schema: PROPOSAL_SCHEMA_VERSION.into(),
        submission_key: discovery_submission_key(&run.run_id, &batch.batch_id),
        base_digest: proposal_base_digest(&fixture.paths, "research").unwrap(),
        source: ProposalSource {
            campaign_id: run.run_id.clone(),
            batch_id: batch.batch_id.clone(),
            agent: "extractor".into(),
            claim_ids: vec![claim.id],
        },
        operations: vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "blank-conflict".into(),
        }],
    };
    ProposalStore::new(fixture.paths.clone())
        .stage_proposal("research", &input)
        .unwrap();
    let err = store
        .acknowledge_batch("research", &run.run_id, &batch.batch_id, "")
        .unwrap_err();
    assert!(err.to_string().contains("durable proposal"), "{err}");
}

#[test]
fn invalidated_runs_close_acknowledgement_and_new_submissions() {
    let fixture = fixture("invalidated-closed");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000354",
        "invalidated close token\n".into(),
    );
    let store = discovery(&fixture);
    let run = store
        .begin_discovery("research", DEFAULT_BATCH_BYTE_LIMIT)
        .unwrap();
    let batch = store
        .next_batch("research", &run.run_id)
        .unwrap()
        .batch
        .unwrap();
    approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000355",
        "invalidating token\n".into(),
    );
    assert_eq!(
        store.next_batch("research", &run.run_id).unwrap().status,
        DISCOVERY_NEXT_INVALIDATED
    );
    let err = store
        .acknowledge_batch("research", &run.run_id, &batch.batch_id, "")
        .unwrap_err();
    assert!(err.to_string().contains("invalidated"), "{err}");

    let input = ProposalSubmission {
        schema: PROPOSAL_SCHEMA_VERSION.into(),
        submission_key: discovery_submission_key(&run.run_id, &batch.batch_id),
        base_digest: proposal_base_digest(&fixture.paths, "research").unwrap(),
        source: ProposalSource {
            campaign_id: run.run_id.clone(),
            batch_id: batch.batch_id.clone(),
            agent: "extractor".into(),
            claim_ids: vec![claim.id],
        },
        operations: vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "invalidated-close".into(),
        }],
    };
    let err = ProposalStore::new(fixture.paths.clone())
        .stage_proposal("research", &input)
        .unwrap_err();
    assert!(err.to_string().contains("invalidated"), "{err}");
}

#[test]
fn checkpoint_must_cover_the_exact_snapshot_prefix() {
    let fixture = fixture("checkpoint-prefix");
    for (id, body) in [
        ("clm_a0000000000000000000000000000356", "one\n"),
        ("clm_a0000000000000000000000000000357", "two\n"),
    ] {
        approved_claim(&fixture, id, body.into());
    }
    let store = discovery(&fixture);
    let run = store
        .begin_discovery("research", DEFAULT_BATCH_BYTE_LIMIT)
        .unwrap();
    let path = fixture
        .paths
        .workspaces_dir
        .join("research/ontology/discovery")
        .join(format!("{}.json", run.run_id));
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    value["next_index"] = serde_json::json!(1);
    std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    let err = store.next_batch("research", &run.run_id).unwrap_err();
    assert!(err.to_string().contains("malformed"), "{err}");
    assert!(err.to_string().contains("next_index"), "{err}");
}

#[test]
fn batch_byte_length_matches_the_serialized_claim_array() {
    let fixture = fixture("exact-byte-length");
    approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000358",
        "byte length token\n".into(),
    );
    let store = discovery(&fixture);
    let run = store
        .begin_discovery("research", DEFAULT_BATCH_BYTE_LIMIT)
        .unwrap();
    let batch = store
        .next_batch("research", &run.run_id)
        .unwrap()
        .batch
        .unwrap();
    let record_len = serde_json::to_vec(&batch.claims[0]).unwrap().len();
    assert_eq!(batch.claims[0].byte_length, record_len);
    assert_eq!(batch.byte_length, 2 + record_len);
}

#[test]
fn claims_after_the_historical_scope_are_not_exported() {
    let fixture = fixture("historical-scope");
    approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000359",
        "future scope token\n".into(),
    );
    let early = FixedClock::new(Utc.with_ymd_and_hms(2026, 9, 1, 9, 0, 0).unwrap());
    let store = DiscoveryStore::with_clock(fixture.paths.clone(), Arc::new(early));
    let run = store
        .begin_discovery("research", DEFAULT_BATCH_BYTE_LIMIT)
        .unwrap();
    let err = store.next_batch("research", &run.run_id).unwrap_err();
    assert!(err.to_string().contains("historical scope"), "{err}");
}
