//! Wave 5 ontology owner review, recoverable application, staleness, and rollback.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use zbrain::claims::{Claim, ClaimStore, CLAIM_BASIS_OWNER, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::ontology::Registry;
use zbrain::ontology_apply::OntologyApplyStore;
use zbrain::ontology_proposal::{
    proposal_base_digest, ProposalOperation, ProposalSource, ProposalStore, ProposalSubmission,
    PROPOSAL_SCHEMA_VERSION, PROPOSAL_STATUS_APPLIED, PROPOSAL_STATUS_PENDING,
    PROPOSAL_STATUS_REJECTED, PROPOSAL_STATUS_ROLLED_BACK,
};
use zbrain::paths::{Options, Paths};
use zbrain::query::{trusted_query, TrustedQueryOptions};
use zbrain::workspace::create_workspace;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn at() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 3, 9, 0, 0).unwrap()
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
        "zbrain-ontology-apply-{}-{}-{name}",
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
    let ontology = fixture.paths.workspaces_dir.join("research/ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    std::fs::write(
        ontology.join("subjects.yaml"),
        "version: 1\nsubjects:\n  alpha:\n    kind: system\n",
    )
    .unwrap();
}

fn approved_claim(fixture: &Fixture, id: &str, token: &str) -> Claim {
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let claim = store
        .write_draft(
            "research",
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: id.into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: format!("Apply source {id}"),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-09-03T09:00:00Z".into(),
                created_by: "owner".into(),
                body: format!("{token}\n"),
                ..Claim::default()
            },
        )
        .unwrap();
    store.approve("research", &claim.id).unwrap()
}

fn stage(
    fixture: &Fixture,
    key: &str,
    claim_id: &str,
    operations: Vec<ProposalOperation>,
) -> zbrain::ontology_proposal::Proposal {
    let submission = ProposalSubmission {
        schema: PROPOSAL_SCHEMA_VERSION.into(),
        submission_key: key.into(),
        base_digest: proposal_base_digest(&fixture.paths, "research").unwrap(),
        source: ProposalSource {
            agent: "apply-test".into(),
            claim_ids: vec![claim_id.into()],
            ..ProposalSource::default()
        },
        operations,
    };
    let staged = ProposalStore::new(fixture.paths.clone())
        .stage_proposal("research", &submission)
        .unwrap();
    ProposalStore::new(fixture.paths.clone())
        .read_proposal("research", &staged.proposal_id)
        .unwrap()
}

fn workspace_file(fixture: &Fixture, relative: &str) -> PathBuf {
    fixture.paths.workspaces_dir.join("research").join(relative)
}

#[test]
fn digest_bound_review_apply_preserves_signatures_and_alias_query_then_rollback_restores() {
    let fixture = fixture("roundtrip");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000501",
        "roundtrip-token",
    );
    let before_registry =
        std::fs::read(workspace_file(&fixture, "ontology/subjects.yaml")).unwrap();
    let claim_path = workspace_file(&fixture, &format!("wiki/{}", claim.path));
    let before_claim = std::fs::read(&claim_path).unwrap();
    let proposal = stage(
        &fixture,
        "apply-roundtrip",
        &claim.id,
        vec![
            ProposalOperation::AddAlias {
                subject: "alpha".into(),
                alias: "Scarlet".into(),
            },
            ProposalOperation::LinkClaim {
                claim_id: claim.id.clone(),
                subject: "alpha".into(),
            },
        ],
    );
    assert_eq!(proposal.status, PROPOSAL_STATUS_PENDING);

    let apply = OntologyApplyStore::new(fixture.paths.clone());
    let err = apply
        .approve_proposal("research", &proposal.id, "sha256:wrong", "owner")
        .unwrap_err();
    assert!(err.to_string().contains("confirmation digest"), "{err}");
    let approved = apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    assert_eq!(
        approved.status,
        zbrain::ontology_proposal::PROPOSAL_STATUS_APPROVED
    );

    let applied = apply.apply_proposal("research", &proposal.id).unwrap();
    assert_eq!(applied.status, PROPOSAL_STATUS_APPLIED);
    assert!(applied.revision.is_some());
    let registry_text =
        std::fs::read_to_string(workspace_file(&fixture, "ontology/subjects.yaml")).unwrap();
    assert!(registry_text.contains("scarlet"), "{registry_text}");
    let after_claim = std::fs::read(&claim_path).unwrap();
    assert_ne!(after_claim, before_claim);

    let scan = ClaimStore::new(fixture.paths.clone())
        .scan_workspace_trusted("research")
        .unwrap();
    assert!(
        scan.invalid.is_empty(),
        "invalid claims: {:?}",
        scan.invalid
    );
    let answer = trusted_query(
        &fixture.paths,
        TrustedQueryOptions {
            workspace: "research".into(),
            query: "Scarlet".into(),
            ..TrustedQueryOptions::default()
        },
    )
    .unwrap();
    assert_eq!(answer.status, "ready", "query answer: {answer:?}");
    assert!(answer
        .claims
        .as_ref()
        .expect("ready answer has claims")
        .iter()
        .any(|found| found.id == claim.id));

    let rolled_back = apply.rollback_proposal("research", &proposal.id).unwrap();
    assert_eq!(rolled_back.status, PROPOSAL_STATUS_ROLLED_BACK);
    assert_eq!(
        std::fs::read(workspace_file(&fixture, "ontology/subjects.yaml")).unwrap(),
        before_registry
    );
    assert_eq!(std::fs::read(&claim_path).unwrap(), before_claim);
    let scan = ClaimStore::new(fixture.paths.clone())
        .scan_workspace_trusted("research")
        .unwrap();
    assert!(
        scan.invalid.is_empty(),
        "invalid after rollback: {:?}",
        scan.invalid
    );
}

#[test]
fn rejection_writes_no_canonical_mutation() {
    let fixture = fixture("reject");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000502",
        "reject-token",
    );
    let registry_path = workspace_file(&fixture, "ontology/subjects.yaml");
    let before_registry = std::fs::read(&registry_path).unwrap();
    let claim_path = workspace_file(&fixture, &format!("wiki/{}", claim.path));
    let before_claim = std::fs::read(&claim_path).unwrap();
    let proposal = stage(
        &fixture,
        "reject-zero",
        &claim.id,
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "Rejected".into(),
        }],
    );
    let rejected = OntologyApplyStore::new(fixture.paths.clone())
        .reject_proposal("research", &proposal.id, "owner")
        .unwrap();
    assert_eq!(rejected.status, PROPOSAL_STATUS_REJECTED);
    assert_eq!(std::fs::read(&registry_path).unwrap(), before_registry);
    assert_eq!(std::fs::read(&claim_path).unwrap(), before_claim);
}

#[test]
fn stale_approved_proposal_is_rejected_without_mutation() {
    let fixture = fixture("stale");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000503",
        "stale-token",
    );
    let proposal = stage(
        &fixture,
        "stale-apply",
        &claim.id,
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "Stale".into(),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000504",
        "moved-forward",
    );
    let before = std::fs::read(workspace_file(&fixture, "ontology/subjects.yaml")).unwrap();
    let err = apply.apply_proposal("research", &proposal.id).unwrap_err();
    assert!(err.to_string().contains("stale"), "{err}");
    assert_eq!(
        std::fs::read(workspace_file(&fixture, "ontology/subjects.yaml")).unwrap(),
        before
    );
}

#[test]
fn apply_and_rollback_refuse_workspaces_that_would_publish_rejected_indexes() {
    let fixture = fixture("legacy-markdown-indexability");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000521",
        "legacy-indexability-token",
    );
    std::fs::write(
        workspace_file(&fixture, "wiki/projects/legacy.md"),
        b"legacy notes
",
    )
    .unwrap();
    let proposal = stage(
        &fixture,
        "legacy-indexability-apply",
        &claim.id,
        vec![ProposalOperation::LinkClaim {
            claim_id: claim.id.clone(),
            subject: "alpha".into(),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    let err = apply.apply_proposal("research", &proposal.id).unwrap_err();
    assert!(err.to_string().contains("cleanly indexable"), "{err}");

    std::fs::remove_file(workspace_file(&fixture, "wiki/projects/legacy.md")).unwrap();
    zbrain::index::IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    let clean_proposal = stage(
        &fixture,
        "legacy-indexability-apply-clean",
        &claim.id,
        vec![ProposalOperation::LinkClaim {
            claim_id: claim.id.clone(),
            subject: "alpha".into(),
        }],
    );
    apply
        .approve_proposal(
            "research",
            &clean_proposal.id,
            &clean_proposal.digest(),
            "owner",
        )
        .unwrap();
    apply
        .apply_proposal("research", &clean_proposal.id)
        .unwrap();
    std::fs::write(
        workspace_file(&fixture, "wiki/projects/legacy.md"),
        b"legacy notes
",
    )
    .unwrap();
    let err = apply
        .rollback_proposal("research", &clean_proposal.id)
        .unwrap_err();
    assert!(err.to_string().contains("cleanly indexable"), "{err}");
    assert_eq!(
        ProposalStore::new(fixture.paths.clone())
            .read_proposal("research", &clean_proposal.id)
            .unwrap()
            .status,
        PROPOSAL_STATUS_APPLIED
    );
}

#[test]
fn rollback_allows_subject_reference_that_predated_subject_creation() {
    let fixture = fixture("rollback-preexisting-reference");
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000522",
        "preexisting-reference-token",
    );
    let mut linked = claim.clone();
    linked.about.push("gamma".into());
    let claim_path = workspace_file(&fixture, &format!("wiki/{}", claim.path));
    std::fs::write(
        &claim_path,
        zbrain::claims::render_claim_markdown(&linked).unwrap(),
    )
    .unwrap();
    zbrain::index::IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    let proposal = stage(
        &fixture,
        "preexisting-reference-add-subject",
        &claim.id,
        vec![ProposalOperation::AddSubject {
            slug: "gamma".into(),
            kind: "system".into(),
            aliases: vec![],
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &proposal.id).unwrap();
    apply.rollback_proposal("research", &proposal.id).unwrap();
    let registry = Registry::load(&fixture.paths, "research").unwrap();
    assert!(!registry.subjects.contains_key("gamma"));
}

#[test]
fn rollback_refuses_when_current_registry_cannot_rebuild() {
    let fixture = fixture("rollback-unrebuildable-registry");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000523",
        "unrebuildable-registry-token",
    );
    let proposal = stage(
        &fixture,
        "unrebuildable-registry-link",
        &claim.id,
        vec![ProposalOperation::LinkClaim {
            claim_id: claim.id.clone(),
            subject: "alpha".into(),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &proposal.id).unwrap();
    let registry_path = workspace_file(&fixture, "ontology/subjects.yaml");
    std::fs::remove_file(&registry_path).unwrap();
    std::fs::create_dir(&registry_path).unwrap();
    let err = apply
        .rollback_proposal("research", &proposal.id)
        .unwrap_err();
    assert!(err.to_string().contains("not rebuildable"), "{err}");
    assert_eq!(
        ProposalStore::new(fixture.paths.clone())
            .read_proposal("research", &proposal.id)
            .unwrap()
            .status,
        PROPOSAL_STATUS_APPLIED
    );
}

#[test]
fn rollback_allows_unchanged_older_link_when_subject_is_recreated() {
    let fixture = fixture("rollback-older-link-recreated-subject");
    std::fs::create_dir_all(workspace_file(&fixture, "ontology")).unwrap();
    std::fs::write(
        workspace_file(&fixture, "ontology/subjects.yaml"),
        b"version: 1
subjects:
  gamma:
    kind: system
",
    )
    .unwrap();
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000524",
        "older-link-recreated-token",
    );
    let link = stage(
        &fixture,
        "older-link-before-removal",
        &claim.id,
        vec![ProposalOperation::LinkClaim {
            claim_id: claim.id.clone(),
            subject: "gamma".into(),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &link.id, &link.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &link.id).unwrap();
    std::fs::write(
        workspace_file(&fixture, "ontology/subjects.yaml"),
        b"version: 1
subjects: {}
",
    )
    .unwrap();
    zbrain::index::IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();

    let recreate = stage(
        &fixture,
        "recreate-gamma-after-older-link",
        &claim.id,
        vec![ProposalOperation::AddSubject {
            slug: "gamma".into(),
            kind: "system".into(),
            aliases: vec![],
        }],
    );
    apply
        .approve_proposal("research", &recreate.id, &recreate.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &recreate.id).unwrap();
    apply.rollback_proposal("research", &recreate.id).unwrap();
    let registry = Registry::load(&fixture.paths, "research").unwrap();
    assert!(!registry.subjects.contains_key("gamma"));
}

#[test]
fn rollback_blocks_reference_added_after_subject_creation() {
    let fixture = fixture("rollback-manual-reference-after-create");
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000525",
        "manual-reference-after-create-token",
    );
    let proposal = stage(
        &fixture,
        "manual-reference-add-subject",
        &claim.id,
        vec![ProposalOperation::AddSubject {
            slug: "gamma".into(),
            kind: "system".into(),
            aliases: vec![],
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &proposal.id).unwrap();
    let mut linked = claim.clone();
    linked.about.push("gamma".into());
    std::fs::write(
        workspace_file(&fixture, &format!("wiki/{}", claim.path)),
        zbrain::claims::render_claim_markdown(&linked).unwrap(),
    )
    .unwrap();
    let err = apply
        .rollback_proposal("research", &proposal.id)
        .unwrap_err();
    assert!(
        err.to_string().contains("changed after application"),
        "{err}"
    );
    let registry = Registry::load(&fixture.paths, "research").unwrap();
    assert!(registry.subjects.contains_key("gamma"));
}

#[test]
fn rollback_rejects_subject_removal_when_later_applied_links_depend_on_it() {
    let fixture = fixture("rollback-dependent-subject");
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000520",
        "dependent-subject-token",
    );
    let first = stage(
        &fixture,
        "dependent-subject-add",
        &claim.id,
        vec![ProposalOperation::AddSubject {
            slug: "beta".into(),
            kind: "concept".into(),
            aliases: vec![],
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &first.id, &first.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &first.id).unwrap();

    let second = stage(
        &fixture,
        "dependent-subject-link",
        &claim.id,
        vec![ProposalOperation::LinkClaim {
            claim_id: claim.id.clone(),
            subject: "beta".into(),
        }],
    );
    apply
        .approve_proposal("research", &second.id, &second.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &second.id).unwrap();

    let err = apply.rollback_proposal("research", &first.id).unwrap_err();
    assert!(
        err.to_string().contains("changed after application"),
        "{err}"
    );
    let proposals = ProposalStore::new(fixture.paths.clone());
    assert_eq!(
        proposals
            .read_proposal("research", &second.id)
            .unwrap()
            .status,
        PROPOSAL_STATUS_APPLIED
    );
    let registry = Registry::load(&fixture.paths, "research").unwrap();
    assert!(registry.subjects.contains_key("beta"));
}

#[test]
fn intervening_change_blocks_blind_rollback() {
    let fixture = fixture("rollback-conflict");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000505",
        "conflict-token",
    );
    let proposal = stage(
        &fixture,
        "rollback-conflict",
        &claim.id,
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "Conflicted".into(),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &proposal.id).unwrap();
    let registry_path = workspace_file(&fixture, "ontology/subjects.yaml");
    let mut intervening = std::fs::read_to_string(&registry_path).unwrap();
    intervening.push_str("# owner intervening edit\n");
    std::fs::write(&registry_path, intervening).unwrap();
    let err = apply
        .rollback_proposal("research", &proposal.id)
        .unwrap_err();
    assert!(
        err.to_string().contains("changed after application"),
        "{err}"
    );
}

#[test]
fn link_application_rejects_noncanonical_claim_bytes_instead_of_erasing_fields() {
    let fixture = fixture("noncanonical-claim-link");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000519",
        "noncanonical-claim-token",
    );
    let path = workspace_file(&fixture, &format!("wiki/{}", claim.path));
    let original = std::fs::read(&path).unwrap();
    let mut with_custom = String::from_utf8(original.clone()).unwrap();
    with_custom = with_custom.replace(
        "type: zbrain.claim
",
        "type: zbrain.claim
custom_owner_field: keep me
",
    );
    std::fs::write(&path, with_custom.as_bytes()).unwrap();
    zbrain::index::IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    let proposal = stage(
        &fixture,
        "noncanonical-claim-link",
        &claim.id,
        vec![ProposalOperation::LinkClaim {
            claim_id: claim.id.clone(),
            subject: "alpha".into(),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    let err = apply.apply_proposal("research", &proposal.id).unwrap_err();
    assert!(err.to_string().contains("byte-canonical"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), with_custom.as_bytes());
}

#[test]
fn apply_preserves_existing_subjects_that_omit_kind() {
    let fixture = fixture("missing-kind-roundtrip");
    std::fs::create_dir_all(workspace_file(&fixture, "ontology")).unwrap();
    std::fs::write(
        workspace_file(&fixture, "ontology/subjects.yaml"),
        b"version: 1
subjects:
  alpha:
",
    )
    .unwrap();
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000518",
        "missing-kind-token",
    );
    let proposal = stage(
        &fixture,
        "missing-kind-roundtrip",
        &claim.id,
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "AlphaAlias".into(),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &proposal.id).unwrap();
    let rendered =
        std::fs::read_to_string(workspace_file(&fixture, "ontology/subjects.yaml")).unwrap();
    assert!(rendered.contains("alpha"), "{rendered}");
    assert!(!rendered.contains("kind: \\n"), "{rendered}");
    let registry = Registry::load(&fixture.paths, "research").unwrap();
    assert!(registry.problems.is_empty(), "{:?}", registry.problems);
}

#[test]
fn application_to_missing_registry_creates_and_rollback_removes_it() {
    let fixture = fixture("missing-registry");
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000506",
        "create-registry-token",
    );
    let proposal = stage(
        &fixture,
        "create-registry",
        &claim.id,
        vec![ProposalOperation::AddSubject {
            slug: "created".into(),
            kind: "concept".into(),
            aliases: vec!["Created".into()],
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &proposal.id).unwrap();
    let registry_path = workspace_file(&fixture, "ontology/subjects.yaml");
    assert!(registry_path.exists());
    let registry = Registry::load(&fixture.paths, "research").unwrap();
    assert!(registry.subjects.contains_key("created"));
    apply.rollback_proposal("research", &proposal.id).unwrap();
    assert!(!registry_path.exists());
}

#[test]
fn acknowledged_discovery_proposal_can_be_owner_applied() {
    let fixture = fixture("discovery-apply");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000507",
        "discovery-apply-token",
    );
    let discovery = zbrain::ontology_discovery::DiscoveryStore::new(fixture.paths.clone());
    let run = discovery.begin_discovery("research", 64 * 1024).unwrap();
    let next = discovery.next_batch("research", &run.run_id).unwrap();
    let batch = next.batch.expect("first batch");
    let submission = ProposalSubmission {
        schema: PROPOSAL_SCHEMA_VERSION.into(),
        submission_key: zbrain::ontology_discovery::discovery_submission_key(
            &run.run_id,
            &batch.batch_id,
        ),
        base_digest: proposal_base_digest(&fixture.paths, "research").unwrap(),
        source: ProposalSource {
            campaign_id: run.run_id.clone(),
            batch_id: batch.batch_id.clone(),
            agent: "discovery-apply-test".into(),
            claim_ids: vec![claim.id.clone()],
        },
        operations: vec![ProposalOperation::LinkClaim {
            claim_id: claim.id.clone(),
            subject: "alpha".into(),
        }],
    };
    let proposals = ProposalStore::new(fixture.paths.clone());
    let staged = proposals.stage_proposal("research", &submission).unwrap();
    discovery
        .acknowledge_batch(
            "research",
            &run.run_id,
            &batch.batch_id,
            &staged.proposal_id,
        )
        .unwrap();
    let proposal = proposals
        .read_proposal("research", &staged.proposal_id)
        .unwrap();
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    let applied = apply.apply_proposal("research", &proposal.id).unwrap();
    assert_eq!(applied.status, PROPOSAL_STATUS_APPLIED);
    let replayed = proposals.stage_proposal("research", &submission).unwrap();
    assert_eq!(replayed.status, "replayed");
    assert_eq!(replayed.proposal_id, proposal.id);
    discovery
        .acknowledge_batch(
            "research",
            &run.run_id,
            &batch.batch_id,
            &replayed.proposal_id,
        )
        .unwrap();
    let invalidated = discovery.next_batch("research", &run.run_id).unwrap();
    assert_eq!(invalidated.status, "invalidated");
    discovery
        .acknowledge_batch(
            "research",
            &run.run_id,
            &batch.batch_id,
            &replayed.proposal_id,
        )
        .unwrap();
    let scan = ClaimStore::new(fixture.paths.clone())
        .scan_workspace_trusted("research")
        .unwrap();
    assert!(
        scan.invalid.is_empty(),
        "invalid claims: {:?}",
        scan.invalid
    );
    assert_eq!(scan.claims[0].about, vec!["alpha".to_string()]);
}

#[test]
fn interrupted_multi_target_ontology_transition_recovers_consistently() {
    let fixture = fixture("fault-injection");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000508",
        "fault-injection-token",
    );
    let registry_relative = "ontology/subjects.yaml";
    let registry_path = workspace_file(&fixture, registry_relative);
    let registry_before = std::fs::read(&registry_path).unwrap();
    let registry_after = br#"version: 1
subjects:
  alpha:
    kind: system
    aliases:
      - "Recovered"
"#
    .to_vec();
    let claim_path = workspace_file(&fixture, &format!("wiki/{}", claim.path));
    let claim_relative = format!("wiki/{}", claim.path);
    let claim_before = std::fs::read(&claim_path).unwrap();
    let mut edited = claim.clone();
    edited.about.push("alpha".into());
    let claim_after = zbrain::claims::render_claim_markdown(&edited).unwrap();

    let mut targets = vec![
        zbrain::transition::PendingTransitionTarget {
            path: claim_relative.clone(),
            preimage_sha256: zbrain::transition::transition_sha256(&claim_before),
            target_sha256: zbrain::transition::transition_sha256(&claim_after),
            target_bytes: claim_after.clone(),
        },
        zbrain::transition::PendingTransitionTarget {
            path: registry_relative.into(),
            preimage_sha256: zbrain::transition::transition_sha256(&registry_before),
            target_sha256: zbrain::transition::transition_sha256(&registry_after),
            target_bytes: registry_after.clone(),
        },
    ];
    targets.sort_by(|left, right| left.path.cmp(&right.path));
    zbrain::transition::write_pending_transition(
        &fixture.paths,
        "research",
        zbrain::transition::PendingTransition {
            operation_id: "txn_ontology_fault_test".into(),
            kind: "ontology-apply".into(),
            workspace: "research".into(),
            targets: targets.clone(),
        },
    )
    .unwrap();

    let first = &targets[0];
    std::fs::write(workspace_file(&fixture, &first.path), &first.target_bytes).unwrap();
    zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap();
    assert_eq!(std::fs::read(&registry_path).unwrap(), registry_after);
    assert_eq!(std::fs::read(&claim_path).unwrap(), claim_after);
    assert!(!workspace_file(&fixture, ".zbrain/pending-transition.json").exists());
}

#[test]
fn cli_owner_review_approve_apply_and_rollback_are_local_only() {
    let fixture = fixture("cli-owner-review");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000509",
        "cli-owner-review-token",
    );
    let proposal = stage(
        &fixture,
        "cli-owner-review",
        &claim.id,
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "CliAlias".into(),
        }],
    );
    let run_cli = |args: &[String]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_zbrain"))
            .args(args)
            .env("ZBRAIN_HOME", fixture.paths.runtime_dir.clone())
            .env("XDG_CONFIG_HOME", fixture.dir.join("xdg"))
            .env("HOME", fixture.dir.clone())
            .output()
            .unwrap()
    };
    let diff = run_cli(&[
        "ontology".into(),
        "proposal".into(),
        "diff".into(),
        proposal.id.clone(),
        "--workspace".into(),
        "research".into(),
    ]);
    assert!(
        diff.status.success(),
        "diff failed: {}",
        String::from_utf8_lossy(&diff.stderr)
    );
    let diff_json: serde_json::Value = serde_json::from_slice(&diff.stdout).unwrap();
    assert_eq!(diff_json["digest"], proposal.digest());
    let wrong = run_cli(&[
        "ontology".into(),
        "proposal".into(),
        "approve".into(),
        proposal.id.clone(),
        "--confirm-digest".into(),
        "sha256:wrong".into(),
        "--workspace".into(),
        "research".into(),
    ]);
    assert!(!wrong.status.success());
    let approve = run_cli(&[
        "ontology".into(),
        "proposal".into(),
        "approve".into(),
        proposal.id.clone(),
        "--confirm-digest".into(),
        proposal.digest(),
        "--workspace".into(),
        "research".into(),
    ]);
    assert!(
        approve.status.success(),
        "approve failed: {}",
        String::from_utf8_lossy(&approve.stderr)
    );
    let apply = run_cli(&[
        "ontology".into(),
        "proposal".into(),
        "apply".into(),
        proposal.id.clone(),
        "--workspace".into(),
        "research".into(),
    ]);
    assert!(
        apply.status.success(),
        "apply failed: {}",
        String::from_utf8_lossy(&apply.stderr)
    );
    let applied: serde_json::Value = serde_json::from_slice(&apply.stdout).unwrap();
    assert_eq!(applied["status"], PROPOSAL_STATUS_APPLIED);
    let rollback = run_cli(&[
        "ontology".into(),
        "proposal".into(),
        "rollback".into(),
        proposal.id.clone(),
        "--workspace".into(),
        "research".into(),
    ]);
    assert!(
        rollback.status.success(),
        "rollback failed: {}",
        String::from_utf8_lossy(&rollback.stderr)
    );
}

#[test]
fn failed_post_apply_rebuild_fails_closed_then_explicit_rebuild_recovers() {
    let fixture = fixture("rebuild-failure");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000510",
        "rebuild-failure-token",
    );
    zbrain::index::IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    let proposal = stage(
        &fixture,
        "rebuild-failure",
        &claim.id,
        vec![
            ProposalOperation::AddAlias {
                subject: "alpha".into(),
                alias: "RebuildFailure".into(),
            },
            ProposalOperation::LinkClaim {
                claim_id: claim.id.clone(),
                subject: "alpha".into(),
            },
        ],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    let injected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let injected_in_hook = injected.clone();
    let hook_thread = std::thread::current().id();
    let registry_path = workspace_file(&fixture, "ontology/subjects.yaml");
    zbrain::coordination::set_workspace_generation_test_hook(
        zbrain::coordination::WORKSPACE_GENERATION_HOOK_REBUILD_AFTER_SCAN,
        Some(Box::new(move || {
            if std::thread::current().id() != hook_thread {
                return;
            }
            if !injected_in_hook.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let mut bytes = std::fs::read(&registry_path).unwrap();
                bytes.extend_from_slice(b"# injected rebuild race\n");
                std::fs::write(&registry_path, bytes).unwrap();
            }
        })),
    );
    let err = apply.apply_proposal("research", &proposal.id).unwrap_err();
    zbrain::coordination::set_workspace_generation_test_hook(
        zbrain::coordination::WORKSPACE_GENERATION_HOOK_REBUILD_AFTER_SCAN,
        None,
    );
    assert!(err.to_string().contains("index rebuild failed"), "{err}");
    let blocked = trusted_query(
        &fixture.paths,
        TrustedQueryOptions {
            workspace: "research".into(),
            query: "RebuildFailure".into(),
            ..TrustedQueryOptions::default()
        },
    );
    assert!(
        blocked.is_err(),
        "stale index must fail closed: {blocked:?}"
    );
    zbrain::index::IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    let recovered = trusted_query(
        &fixture.paths,
        TrustedQueryOptions {
            workspace: "research".into(),
            query: "RebuildFailure".into(),
            ..TrustedQueryOptions::default()
        },
    )
    .unwrap();
    assert_eq!(recovered.status, "ready", "{recovered:?}");
}

#[test]
fn two_approved_proposals_on_same_base_cannot_both_apply_divergent_edits() {
    let fixture = fixture("same-base-concurrency");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000511",
        "same-base-token",
    );
    let first = stage(
        &fixture,
        "same-base-first",
        &claim.id,
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "FirstWriter".into(),
        }],
    );
    let second = stage(
        &fixture,
        "same-base-second",
        &claim.id,
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "SecondWriter".into(),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    for proposal in [&first, &second] {
        apply
            .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
            .unwrap();
    }
    apply.apply_proposal("research", &first.id).unwrap();
    let err = apply.apply_proposal("research", &second.id).unwrap_err();
    assert!(err.to_string().contains("stale"), "{err}");
    let registry =
        std::fs::read_to_string(workspace_file(&fixture, "ontology/subjects.yaml")).unwrap();
    assert!(registry.contains("firstwriter"));
    assert!(!registry.contains("secondwriter"));
}

#[test]
fn apply_uses_reviewed_canonical_changes_independent_of_operation_order() {
    let fixture = fixture("canonical-operation-order");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000512",
        "operation-order-token",
    );
    let proposal = stage(
        &fixture,
        "operation-order",
        &claim.id,
        vec![
            ProposalOperation::AddAlias {
                subject: "gamma".into(),
                alias: "Carnelian".into(),
            },
            ProposalOperation::AddSubject {
                slug: "gamma".into(),
                kind: "system".into(),
                aliases: Vec::new(),
            },
        ],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &proposal.id).unwrap();
    let registry = Registry::load(&fixture.paths, "research").unwrap();
    assert!(registry.problems.is_empty(), "{:?}", registry.problems);
    assert_eq!(
        registry.subjects["gamma"].aliases,
        vec!["carnelian".to_string()]
    );
}

#[test]
fn apply_resolves_aliases_to_slugs_and_noop_links_stay_byte_identical() {
    let fixture = fixture("canonical-alias-resolution");
    let ontology = fixture.paths.workspaces_dir.join("research/ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    std::fs::write(
        ontology.join("subjects.yaml"),
        "version: 1\nsubjects:\n  alpha:\n    kind: system\n    aliases: [red]\n  beta:\n    kind: component\n    aliases: [blue]\n",
    )
    .unwrap();
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000513",
        "alias-resolution-token",
    );
    let proposal = stage(
        &fixture,
        "canonical-relation",
        &claim.id,
        vec![ProposalOperation::AddRelation {
            subject: "alpha".into(),
            relation: "depends_on".into(),
            target: "blue".into(),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &proposal.id).unwrap();
    let registry = Registry::load(&fixture.paths, "research").unwrap();
    assert!(registry.problems.is_empty(), "{:?}", registry.problems);
    assert_eq!(
        registry.subjects["alpha"].depends_on,
        vec!["beta".to_string()]
    );

    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let draft2 = store
        .write_draft(
            "research",
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: "clm_a0000000000000000000000000000514".into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: "Apply source clm_a0000000000000000000000000000514".into(),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-09-03T09:00:00Z".into(),
                created_by: "owner".into(),
                body: "noop-link-token\n".into(),
                about: vec!["alpha".into()],
                ..Claim::default()
            },
        )
        .unwrap();
    let claim2 = store.approve("research", &draft2.id).unwrap();
    let claim2_path = workspace_file(&fixture, &format!("wiki/{}", claim2.path));
    let before = std::fs::read(&claim2_path).unwrap();
    let link = stage(
        &fixture,
        "noop-link",
        &claim2.id,
        vec![ProposalOperation::LinkClaim {
            claim_id: claim2.id.clone(),
            subject: "alpha".into(),
        }],
    );
    apply
        .approve_proposal("research", &link.id, &link.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &link.id).unwrap();
    assert_eq!(std::fs::read(&claim2_path).unwrap(), before);
}

#[test]
fn scalar_like_subject_slugs_round_trip_as_yaml_strings() {
    let fixture = fixture("scalar-slugs");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000515",
        "scalar-slug-token",
    );
    let proposal = stage(
        &fixture,
        "scalar-slugs",
        &claim.id,
        vec![
            ProposalOperation::AddSubject {
                slug: "true".into(),
                kind: "system".into(),
                aliases: Vec::new(),
            },
            ProposalOperation::AddSubject {
                slug: "null".into(),
                kind: "system".into(),
                aliases: Vec::new(),
            },
            ProposalOperation::AddSubject {
                slug: "123".into(),
                kind: "system".into(),
                aliases: Vec::new(),
            },
        ],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &proposal.id).unwrap();
    let text = std::fs::read_to_string(workspace_file(&fixture, "ontology/subjects.yaml")).unwrap();
    assert!(text.contains("\"true\":"), "{text}");
    assert!(text.contains("\"null\":"), "{text}");
    assert!(text.contains("\"123\":"), "{text}");
    let registry = Registry::load(&fixture.paths, "research").unwrap();
    assert!(registry.problems.is_empty(), "{:?}", registry.problems);
    for slug in ["true", "null", "123"] {
        assert!(registry.subjects.contains_key(slug));
    }
}

#[test]
fn incomplete_revision_fails_before_any_rollback_write() {
    let fixture = fixture("incomplete-revision");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000516",
        "incomplete-revision-token",
    );
    let proposal = stage(
        &fixture,
        "incomplete-revision",
        &claim.id,
        vec![
            ProposalOperation::AddAlias {
                subject: "alpha".into(),
                alias: "Carnelian".into(),
            },
            ProposalOperation::LinkClaim {
                claim_id: claim.id.clone(),
                subject: "alpha".into(),
            },
        ],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &proposal.id).unwrap();
    let registry_path = workspace_file(&fixture, "ontology/subjects.yaml");
    let applied_registry = std::fs::read(&registry_path).unwrap();
    let proposal_path = workspace_file(
        &fixture,
        &format!("ontology/proposals/{}.json", proposal.id),
    );
    let mut stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&proposal_path).unwrap()).unwrap();
    stored["revision"]["targets"]
        .as_array_mut()
        .unwrap()
        .retain(|target| target["path"] == "ontology/subjects.yaml");
    std::fs::write(&proposal_path, serde_json::to_vec_pretty(&stored).unwrap()).unwrap();
    let err = apply
        .rollback_proposal("research", &proposal.id)
        .unwrap_err();
    assert!(err.to_string().contains("revision is incomplete"), "{err}");
    assert_eq!(std::fs::read(&registry_path).unwrap(), applied_registry);
}

#[test]
fn recovery_accepts_exactly_published_new_registry_and_reject_is_blocked_by_journal() {
    let fixture = fixture("journal-edge-cases");
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000517",
        "journal-edge-token",
    );
    let registry_relative = "ontology/subjects.yaml";
    let registry_path = workspace_file(&fixture, registry_relative);
    std::fs::create_dir_all(registry_path.parent().unwrap()).unwrap();
    let registry_after = br#"version: 1
subjects:
  "gamma":
    kind: system
"#
    .to_vec();
    let target = zbrain::transition::PendingTransitionTarget {
        path: registry_relative.into(),
        preimage_sha256: zbrain::transition::TRANSITION_PREIMAGE_MISSING.into(),
        target_sha256: zbrain::transition::transition_sha256(&registry_after),
        target_bytes: registry_after.clone(),
    };
    zbrain::transition::write_pending_transition(
        &fixture.paths,
        "research",
        zbrain::transition::PendingTransition {
            operation_id: "txn_missing_registry_exact".into(),
            kind: "ontology-apply".into(),
            workspace: "research".into(),
            targets: vec![target],
        },
    )
    .unwrap();
    std::fs::write(&registry_path, &registry_after).unwrap();
    zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap();
    assert_eq!(std::fs::read(&registry_path).unwrap(), registry_after);

    let proposal = stage(
        &fixture,
        "reject-during-journal",
        &claim.id,
        vec![ProposalOperation::AddAlias {
            subject: "gamma".into(),
            alias: "Journal".into(),
        }],
    );
    let before = std::fs::read(&registry_path).unwrap();
    let after = br#"version: 1
subjects:
  "gamma":
    kind: system
    aliases:
      - "journal"
"#
    .to_vec();
    zbrain::transition::write_pending_transition(
        &fixture.paths,
        "research",
        zbrain::transition::PendingTransition {
            operation_id: "txn_reject_block".into(),
            kind: "ontology-apply".into(),
            workspace: "research".into(),
            targets: vec![zbrain::transition::PendingTransitionTarget {
                path: registry_relative.into(),
                preimage_sha256: zbrain::transition::transition_sha256(&before),
                target_sha256: zbrain::transition::transition_sha256(&after),
                target_bytes: after,
            }],
        },
    )
    .unwrap();
    let err = OntologyApplyStore::new(fixture.paths.clone())
        .reject_proposal("research", &proposal.id, "owner")
        .unwrap_err();
    assert!(err.to_string().contains("pending transition"), "{err}");
}

#[test]
fn rollback_rejects_missing_preimage_for_existing_signed_claim() {
    let fixture = fixture("rollback-missing-claim-preimage");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000518",
        "missing-preimage-token",
    );
    let proposal = stage(
        &fixture,
        "missing-preimage",
        &claim.id,
        vec![ProposalOperation::LinkClaim {
            claim_id: claim.id.clone(),
            subject: "alpha".into(),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &proposal.id).unwrap();
    let claim_path = workspace_file(&fixture, &format!("wiki/{}", claim.path));
    let applied_bytes = std::fs::read(&claim_path).unwrap();
    let proposal_path = workspace_file(
        &fixture,
        &format!("ontology/proposals/{}.json", proposal.id),
    );
    let mut stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&proposal_path).unwrap()).unwrap();
    stored["revision"]["targets"][0]["before_sha256"] =
        serde_json::json!(zbrain::transition::TRANSITION_PREIMAGE_MISSING);
    std::fs::write(&proposal_path, serde_json::to_vec_pretty(&stored).unwrap()).unwrap();
    let err = apply
        .rollback_proposal("research", &proposal.id)
        .unwrap_err();
    assert!(err.to_string().contains("missing preimage"), "{err}");
    assert_eq!(std::fs::read(&claim_path).unwrap(), applied_bytes);
}

#[test]
fn rollback_matches_the_exact_canonical_claim_path() {
    let fixture = fixture("rollback-exact-claim-path");
    write_registry(&fixture);
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000519",
        "exact-path-token",
    );
    let original_path = workspace_file(&fixture, &format!("wiki/{}", claim.path));
    let renamed_path = original_path.with_file_name("architecture.md");
    std::fs::rename(&original_path, &renamed_path).unwrap();
    let scan = ClaimStore::new(fixture.paths.clone())
        .scan_workspace("research")
        .unwrap();
    let claim = scan
        .claims
        .iter()
        .find(|claim| claim.id == "clm_a0000000000000000000000000000519")
        .unwrap()
        .clone();
    assert!(claim.path.ends_with("architecture.md"));
    let proposal = stage(
        &fixture,
        "exact-path",
        &claim.id,
        vec![ProposalOperation::LinkClaim {
            claim_id: claim.id.clone(),
            subject: "alpha".into(),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal("research", &proposal.id).unwrap();

    let proposal_path = workspace_file(
        &fixture,
        &format!("ontology/proposals/{}.json", proposal.id),
    );
    let original_proposal_bytes = std::fs::read(&proposal_path).unwrap();
    let copy_path = workspace_file(&fixture, "ontology/copy-target.md");
    std::fs::copy(&renamed_path, &copy_path).unwrap();
    let mut stored: serde_json::Value = serde_json::from_slice(&original_proposal_bytes).unwrap();
    stored["revision"]["targets"][0]["path"] = serde_json::json!("ontology/copy-target.md");
    std::fs::write(&proposal_path, serde_json::to_vec_pretty(&stored).unwrap()).unwrap();
    let err = apply
        .rollback_proposal("research", &proposal.id)
        .unwrap_err();
    assert!(
        err.to_string().contains("missing exact claim target"),
        "{err}"
    );

    std::fs::write(&proposal_path, original_proposal_bytes).unwrap();
    apply.rollback_proposal("research", &proposal.id).unwrap();
    let scan = ClaimStore::new(fixture.paths.clone())
        .scan_workspace("research")
        .unwrap();
    let restored = scan
        .claims
        .iter()
        .find(|candidate| candidate.id == claim.id)
        .unwrap();
    assert!(restored.about.is_empty(), "{:?}", restored.about);
}

#[test]
fn oversized_rendered_registry_is_rejected_before_publication() {
    let fixture = fixture("oversized-rendered-registry");
    let ontology = fixture.paths.workspaces_dir.join("research/ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    let registry_path = ontology.join("subjects.yaml");
    let large_alias = "x".repeat(1_048_430);
    std::fs::write(
        &registry_path,
        format!(
            "version: 1\nsubjects:\n  alpha:\n    kind: system\n    aliases:\n      - \"carnelian\"\n      - \"{large_alias}\"\n"
        ),
    )
    .unwrap();
    let before = std::fs::read(&registry_path).unwrap();
    assert!(before.len() < (1usize << 20));
    let claim = approved_claim(
        &fixture,
        "clm_a0000000000000000000000000000520",
        "oversized-registry-token",
    );
    let proposal = stage(
        &fixture,
        "oversized-registry",
        &claim.id,
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "w".repeat(150),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    let err = apply.apply_proposal("research", &proposal.id).unwrap_err();
    assert!(err.to_string().contains("byte limit"), "{err}");
    assert_eq!(std::fs::read(&registry_path).unwrap(), before);
}
