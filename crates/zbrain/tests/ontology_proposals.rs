//! Wave 2 ontology proposal acceptance: deterministic previews, validation,
//! durable workspace-local staging, replay and stale-base behavior.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use zbrain::claims::{
    write_claim_atomic, Claim, ClaimStore, CLAIM_BASIS_OWNER, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE,
};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::coordination::read_workspace_generation;
use zbrain::index::IndexStore;
use zbrain::manifest::build_trust_input_manifest;
use zbrain::ontology_proposal::{
    preview_proposal_operations, proposal_base_digest, ProposalOperation, ProposalSource,
    ProposalStore, ProposalSubmission, PROPOSAL_SCHEMA_VERSION, PROPOSAL_STATUS_APPLIED,
    PROPOSAL_STATUS_APPROVED, PROPOSAL_STATUS_PENDING, PROPOSAL_STATUS_ROLLED_BACK,
    STAGE_STATUS_REJECTED, STAGE_STATUS_REPLAYED, STAGE_STATUS_STAGED, STAGE_STATUS_STALE,
};
use zbrain::paths::{Options, Paths};
use zbrain::query::{trusted_query, TrustedQueryOptions};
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
        "zbrain-ontology-proposals-{}-{}-{name}",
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

fn write_registry(fixture: &Fixture, extra: &str) {
    let ontology = fixture
        .paths
        .workspaces_dir
        .join("research")
        .join("ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    std::fs::write(
        ontology.join("subjects.yaml"),
        format!(
            "version: 1\nsubjects:\n  alpha:\n    kind: system\n    aliases: [Alpha]\n  beta:\n    kind: component\n{extra}"
        ),
    )
    .unwrap();
}

fn write_profile(fixture: &Fixture, kinds: &str) {
    let ontology = fixture
        .paths
        .workspaces_dir
        .join("research")
        .join("ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    std::fs::write(
        ontology.join("profile.yaml"),
        format!("version: 1\nallowed_kinds: {kinds}\n"),
    )
    .unwrap();
}

fn approved_claim(fixture: &Fixture, id: &str, about: &[&str]) -> Claim {
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let claim = store
        .write_draft(
            "research",
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: id.into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: format!("Proposal source {id}"),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-09-02T09:00:00Z".into(),
                created_by: "owner".into(),
                body: "ontology proposal source token\n".into(),
                about: about.iter().map(|value| value.to_string()).collect(),
                ..Claim::default()
            },
        )
        .unwrap();
    store.approve("research", &claim.id).unwrap()
}

fn source(claim_id: &str) -> ProposalSource {
    ProposalSource {
        agent: "test-agent".into(),
        claim_ids: vec![claim_id.into()],
        ..ProposalSource::default()
    }
}

fn submission(
    fixture: &Fixture,
    key: &str,
    source: ProposalSource,
    operations: Vec<ProposalOperation>,
) -> ProposalSubmission {
    ProposalSubmission {
        schema: PROPOSAL_SCHEMA_VERSION.into(),
        submission_key: key.into(),
        base_digest: proposal_base_digest(&fixture.paths, "research").unwrap(),
        source,
        operations,
    }
}

fn proposal_operations(claim_id: &str) -> Vec<ProposalOperation> {
    vec![
        ProposalOperation::LinkClaim {
            claim_id: claim_id.into(),
            subject: "ALPHA".into(),
        },
        ProposalOperation::AddAlias {
            subject: "gamma".into(),
            alias: "gamma-secondary".into(),
        },
        ProposalOperation::AddRelation {
            subject: "gamma".into(),
            relation: "part_of".into(),
            target: "alpha".into(),
        },
        ProposalOperation::AddSubject {
            slug: "gamma".into(),
            kind: "component".into(),
            aliases: vec!["Gamma API".into()],
        },
    ]
}

#[test]
fn preview_is_deterministic_and_reports_changes_and_noops() {
    let fixture = fixture("deterministic");
    write_registry(&fixture, "");
    let claim = approved_claim(&fixture, "clm_a0000000000000000000000000000201", &["alpha"]);
    let operations = proposal_operations(&claim.id);
    let mut reversed = operations.clone();
    reversed.reverse();

    let first =
        preview_proposal_operations(&fixture.paths, "research", &source(&claim.id), &operations)
            .unwrap();
    let second =
        preview_proposal_operations(&fixture.paths, "research", &source(&claim.id), &reversed)
            .unwrap();
    assert!(first.valid, "{:?}", first.issues);
    assert_eq!(first, second, "input order changed the preview");

    let change_keys: Vec<String> = first
        .changes
        .iter()
        .map(|change| {
            format!(
                "{}:{}:{}:{}",
                change.operation, change.subject, change.field, change.value
            )
        })
        .collect();
    assert_eq!(
        change_keys,
        vec![
            "add_alias:gamma:aliases:gamma api".to_string(),
            "add_alias:gamma:aliases:gamma-secondary".to_string(),
            "add_subject:gamma:kind:component".to_string(),
            "add_relation:gamma:part_of:alpha".to_string(),
        ]
    );
    assert!(
        first
            .noops
            .iter()
            .any(|change| change.operation == "link_claim" && change.claim_id == claim.id),
        "{:?}",
        first.noops
    );
}

#[test]
fn validation_blocks_alias_cycles_unknown_claims_and_disallowed_kinds() {
    let fixture = fixture("validation");
    write_registry(&fixture, "");
    write_profile(&fixture, "[system]");
    let claim = approved_claim(&fixture, "clm_a0000000000000000000000000000202", &[]);
    let foreign_claim = "clm_f0000000000000000000000000000203";
    let operations = vec![
        ProposalOperation::AddSubject {
            slug: "gamma".into(),
            kind: "component".into(),
            aliases: vec![],
        },
        ProposalOperation::AddAlias {
            subject: "beta".into(),
            alias: "alpha".into(),
        },
        ProposalOperation::AddRelation {
            subject: "alpha".into(),
            relation: "part_of".into(),
            target: "beta".into(),
        },
        ProposalOperation::AddRelation {
            subject: "beta".into(),
            relation: "part_of".into(),
            target: "alpha".into(),
        },
        ProposalOperation::LinkClaim {
            claim_id: foreign_claim.into(),
            subject: "alpha".into(),
        },
    ];
    let mut source = source(&claim.id);
    source.claim_ids.push(foreign_claim.into());
    let preview =
        preview_proposal_operations(&fixture.paths, "research", &source, &operations).unwrap();
    assert!(!preview.valid);
    for code in [
        "kind_not_allowed",
        "alias_collision",
        "part_of_cycle",
        "unknown_claim",
        "unknown_source_claim",
    ] {
        assert!(
            preview.issues.iter().any(|issue| issue.code == code),
            "missing {code}: {:?}",
            preview.issues
        );
    }
}

#[test]
fn staging_is_durable_restricted_replayable_and_does_not_mutate_trust_inputs() {
    let fixture = fixture("staging");
    write_registry(&fixture, "");
    let claim = approved_claim(&fixture, "clm_a0000000000000000000000000000204", &["alpha"]);
    let registry_path = fixture
        .paths
        .workspaces_dir
        .join("research/ontology/subjects.yaml");
    let registry_before = std::fs::read(&registry_path).unwrap();
    let digest_before = build_trust_input_manifest(&fixture.paths, "research")
        .unwrap()
        .digest;
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    let query_options = TrustedQueryOptions {
        workspace: "research".into(),
        query: "ontology proposal source token".into(),
        limit: 10,
        ..TrustedQueryOptions::default()
    };
    let ask_before =
        serde_json::to_value(trusted_query(&fixture.paths, query_options.clone()).unwrap())
            .unwrap();
    let generation_before = read_workspace_generation(&fixture.paths, "research").unwrap();
    let input = submission(
        &fixture,
        "batch-1-proposal",
        source(&claim.id),
        proposal_operations(&claim.id),
    );
    let store = ProposalStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let staged = store.stage_proposal("research", &input).unwrap();
    assert_eq!(staged.status, STAGE_STATUS_STAGED);
    assert!(staged.preview.valid);
    assert!(!staged.proposal_id.is_empty());

    let proposal_path = fixture
        .paths
        .workspaces_dir
        .join("research/ontology/proposals")
        .join(format!("{}.json", staged.proposal_id));
    let metadata = std::fs::metadata(&proposal_path).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    let directory_metadata = std::fs::metadata(proposal_path.parent().unwrap()).unwrap();
    assert_eq!(directory_metadata.permissions().mode() & 0o777, 0o700);

    let reloaded = ProposalStore::new(fixture.paths.clone())
        .read_proposal("research", &staged.proposal_id)
        .unwrap();
    assert_eq!(reloaded.status, PROPOSAL_STATUS_PENDING);
    assert_eq!(reloaded.digest(), staged.digest);
    assert_eq!(std::fs::read(&registry_path).unwrap(), registry_before);
    assert_eq!(
        build_trust_input_manifest(&fixture.paths, "research")
            .unwrap()
            .digest,
        digest_before
    );

    let replay = store.stage_proposal("research", &input).unwrap();
    assert_eq!(replay.status, STAGE_STATUS_REPLAYED);
    assert_eq!(replay.proposal_id, staged.proposal_id);
    assert_eq!(
        store.list_proposals("research").unwrap().len(),
        1,
        "replay duplicated the proposal"
    );
    let ask_after =
        serde_json::to_value(trusted_query(&fixture.paths, query_options).unwrap()).unwrap();
    assert_eq!(ask_before, ask_after, "staging changed trusted retrieval");
    let generation_after = read_workspace_generation(&fixture.paths, "research").unwrap();
    assert_eq!(generation_before.current, generation_after.current);
    assert_eq!(generation_before.published, generation_after.published);

    let mut reordered = input.clone();
    reordered.operations.reverse();
    let reordered_replay = store.stage_proposal("research", &reordered).unwrap();
    assert_eq!(reordered_replay.status, STAGE_STATUS_REPLAYED);
    assert_eq!(reordered_replay.proposal_id, staged.proposal_id);

    let mut conflicting = input.clone();
    conflicting.operations.push(ProposalOperation::AddAlias {
        subject: "alpha".into(),
        alias: "alpha-extra".into(),
    });
    let err = store.stage_proposal("research", &conflicting).unwrap_err();
    assert!(
        err.to_string()
            .contains("already used with a different payload"),
        "{err}"
    );
}

#[test]
fn non_approved_claims_are_not_valid_proposal_sources_or_link_targets() {
    let fixture = fixture("non-approved-filter");
    write_registry(&fixture, "");
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let draft = store
        .write_draft(
            "research",
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: "clm_d0000000000000000000000000000208".into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: "Draft ontology source".into(),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-09-02T09:00:00Z".into(),
                created_by: "owner".into(),
                body: "draft ontology proposal source token\n".into(),
                ..Claim::default()
            },
        )
        .unwrap();
    let source = source(&draft.id);
    let preview = preview_proposal_operations(
        &fixture.paths,
        "research",
        &source,
        &[ProposalOperation::LinkClaim {
            claim_id: draft.id.clone(),
            subject: "alpha".into(),
        }],
    )
    .unwrap();
    assert!(!preview.valid);
    assert!(preview
        .issues
        .iter()
        .any(|issue| issue.code == "unknown_source_claim"));
    assert!(preview
        .issues
        .iter()
        .any(|issue| issue.code == "unknown_claim"));
}

#[test]
fn proposal_base_digest_covers_unsigned_about_and_profile_bytes() {
    let fixture = fixture("base-digest-about-profile");
    write_registry(&fixture, "");
    let claim = approved_claim(&fixture, "clm_a0000000000000000000000000000209", &[]);
    let initial = proposal_base_digest(&fixture.paths, "research").unwrap();
    let tagged = Claim {
        about: vec!["alpha".into()],
        ..claim.clone()
    };
    let claim_path = fixture
        .paths
        .workspaces_dir
        .join("research/wiki")
        .join(&claim.path);
    write_claim_atomic(&claim_path, &tagged).unwrap();
    let after_about = proposal_base_digest(&fixture.paths, "research").unwrap();
    assert_ne!(initial, after_about);
    let trusted = ClaimStore::new(fixture.paths.clone())
        .read_trusted("research", &claim.id)
        .unwrap();
    assert_eq!(trusted.verified_digest, claim.verified_digest);
    assert_eq!(trusted.verified_sig, claim.verified_sig);

    write_profile(&fixture, "[system]");
    let after_profile = proposal_base_digest(&fixture.paths, "research").unwrap();
    assert_ne!(after_about, after_profile);
}

#[test]
fn invalid_proposals_and_stale_bases_are_not_staged() {
    let fixture = fixture("rejected-stale");
    write_registry(&fixture, "");
    write_profile(&fixture, "[system]");
    let claim = approved_claim(&fixture, "clm_a0000000000000000000000000000205", &[]);
    let invalid = submission(
        &fixture,
        "invalid-proposal",
        source(&claim.id),
        vec![ProposalOperation::AddSubject {
            slug: "gamma".into(),
            kind: "component".into(),
            aliases: vec![],
        }],
    );
    let store = ProposalStore::new(fixture.paths.clone());
    let rejected = store.stage_proposal("research", &invalid).unwrap();
    assert_eq!(rejected.status, STAGE_STATUS_REJECTED);
    assert!(rejected.proposal_id.is_empty());
    assert!(store.list_proposals("research").unwrap().is_empty());

    let stale_input = submission(
        &fixture,
        "stale-proposal",
        source(&claim.id),
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "alpha-stale".into(),
        }],
    );
    let registry_path = fixture
        .paths
        .workspaces_dir
        .join("research/ontology/subjects.yaml");
    let mut registry = std::fs::read_to_string(&registry_path).unwrap();
    registry.push_str("  delta:\n    kind: system\n");
    std::fs::write(&registry_path, registry).unwrap();
    let stale = store.stage_proposal("research", &stale_input).unwrap();
    assert_eq!(stale.status, STAGE_STATUS_STALE);
    assert!(stale.proposal_id.is_empty());
    assert!(store.list_proposals("research").unwrap().is_empty());

    write_profile(&fixture, "[system, component]");
    let profile_stale_input = submission(
        &fixture,
        "profile-stale-proposal",
        source(&claim.id),
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "alpha-profile-stale".into(),
        }],
    );
    write_profile(&fixture, "[system]");
    let profile_stale = store
        .stage_proposal("research", &profile_stale_input)
        .unwrap();
    assert_eq!(profile_stale.status, STAGE_STATUS_STALE);
    assert!(store.list_proposals("research").unwrap().is_empty());
}

#[test]
fn references_existing_only_in_another_workspace_are_rejected() {
    let fixture = fixture("foreign-reference");
    write_registry(&fixture, "");
    create_workspace(&fixture.paths, "other", &FixedClock::new(at())).unwrap();
    let foreign_id = "clm_e0000000000000000000000000000210";
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let foreign = store
        .write_draft(
            "other",
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: foreign_id.into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: "Foreign ontology source".into(),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-09-02T09:00:00Z".into(),
                created_by: "owner".into(),
                body: "foreign ontology proposal source token\n".into(),
                ..Claim::default()
            },
        )
        .unwrap();
    store.approve("other", &foreign.id).unwrap();

    let preview = preview_proposal_operations(
        &fixture.paths,
        "research",
        &source(foreign_id),
        &[ProposalOperation::LinkClaim {
            claim_id: foreign_id.into(),
            subject: "alpha".into(),
        }],
    )
    .unwrap();
    assert!(!preview.valid);
    assert!(preview
        .issues
        .iter()
        .any(|issue| issue.code == "unknown_source_claim"));
    assert!(preview
        .issues
        .iter()
        .any(|issue| issue.code == "unknown_claim"));
}

#[test]
fn uppercase_subject_slugs_are_rejected_before_staging() {
    let fixture = fixture("uppercase-slug");
    write_registry(&fixture, "");
    let operation = ProposalOperation::AddSubject {
        slug: "Gamma".into(),
        kind: "component".into(),
        aliases: vec![],
    };
    assert!(
        zbrain::ontology_proposal::ProposalStore::new(fixture.paths.clone())
            .stage_proposal(
                "research",
                &submission(
                    &fixture,
                    "uppercase-slug",
                    ProposalSource::default(),
                    vec![operation]
                )
            )
            .is_err()
    );
}

#[test]
fn validation_matches_registry_alias_collision_normalization() {
    let fixture = fixture("unicode-alias-collision");
    let ontology = fixture
        .paths
        .workspaces_dir
        .join("research")
        .join("ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    std::fs::write(
        ontology.join("subjects.yaml"),
        "version: 1
subjects:
  alpha:
    kind: system
    aliases: [red, Đội]
  beta:
    kind: component
",
    )
    .unwrap();
    let preview = preview_proposal_operations(
        &fixture.paths,
        "research",
        &ProposalSource::default(),
        &[
            ProposalOperation::AddSubject {
                slug: "red".into(),
                kind: "component".into(),
                aliases: vec![],
            },
            ProposalOperation::AddAlias {
                subject: "beta".into(),
                alias: "ĐỘI".into(),
            },
        ],
    )
    .unwrap();
    assert!(!preview.valid);
    assert!(preview
        .issues
        .iter()
        .any(|issue| issue.code == "subject_alias_collision"));
    assert!(preview
        .issues
        .iter()
        .any(|issue| issue.code == "alias_collision"));
}

#[test]
fn semantic_duplicate_claim_links_are_noops_and_alias_chains_are_order_independent() {
    let fixture = fixture("semantic-links-alias-chains");
    let ontology = fixture
        .paths
        .workspaces_dir
        .join("research")
        .join("ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    std::fs::write(
        ontology.join("subjects.yaml"),
        "version: 1
subjects:
  alpha:
    kind: system
    aliases: [red]
  beta:
    kind: component
",
    )
    .unwrap();
    let claim = approved_claim(&fixture, "clm_a0000000000000000000000000000211", &[]);
    let preview = preview_proposal_operations(
        &fixture.paths,
        "research",
        &source(&claim.id),
        &[
            ProposalOperation::LinkClaim {
                claim_id: claim.id.clone(),
                subject: "alpha".into(),
            },
            ProposalOperation::LinkClaim {
                claim_id: claim.id.clone(),
                subject: "red".into(),
            },
            ProposalOperation::AddAlias {
                subject: "beta".into(),
                alias: "aardvark".into(),
            },
            ProposalOperation::AddAlias {
                subject: "aardvark".into(),
                alias: "final".into(),
            },
        ],
    )
    .unwrap();
    assert!(preview.valid, "{:?}", preview.issues);
    let link_changes = preview
        .changes
        .iter()
        .filter(|change| change.operation == "link_claim")
        .count();
    assert_eq!(link_changes, 1, "{:?}", preview.changes);
    assert!(preview
        .noops
        .iter()
        .any(|change| change.operation == "link_claim"));
    for alias in ["aardvark", "final"] {
        assert!(preview.changes.iter().any(|change| {
            change.operation == "add_alias" && change.subject == "beta" && change.value == alias
        }));
    }
}

#[test]
fn replay_returns_the_stored_preview_even_after_workspace_input_changes() {
    let fixture = fixture("replay-stored-preview");
    write_registry(&fixture, "");
    let claim = approved_claim(&fixture, "clm_a0000000000000000000000000000212", &[]);
    let input = submission(
        &fixture,
        "replay-preview",
        source(&claim.id),
        vec![ProposalOperation::LinkClaim {
            claim_id: claim.id.clone(),
            subject: "alpha".into(),
        }],
    );
    let store = ProposalStore::new(fixture.paths.clone());
    let staged = store.stage_proposal("research", &input).unwrap();
    assert_eq!(staged.status, STAGE_STATUS_STAGED);
    assert!(staged
        .preview
        .changes
        .iter()
        .any(|change| change.operation == "link_claim"));

    let tagged = Claim {
        about: vec!["alpha".into()],
        ..claim.clone()
    };
    let claim_path = fixture
        .paths
        .workspaces_dir
        .join("research/wiki")
        .join(&claim.path);
    write_claim_atomic(&claim_path, &tagged).unwrap();
    let replay = store.stage_proposal("research", &input).unwrap();
    assert_eq!(replay.status, STAGE_STATUS_REPLAYED);
    assert_eq!(replay.preview, staged.preview);

    let mut fresh_key = input.clone();
    fresh_key.submission_key = "fresh-key-after-about-change".into();
    let stale = store.stage_proposal("research", &fresh_key).unwrap();
    assert_eq!(stale.status, STAGE_STATUS_STALE);
}

#[test]
fn stored_illegal_transition_edges_fail_closed() {
    let fixture = fixture("illegal-stored-transition");
    write_registry(&fixture, "");
    let input = submission(
        &fixture,
        "illegal-transition",
        ProposalSource::default(),
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "alpha-illegal".into(),
        }],
    );
    let store = ProposalStore::new(fixture.paths.clone());
    let staged = store.stage_proposal("research", &input).unwrap();
    let path = fixture
        .paths
        .workspaces_dir
        .join("research/ontology/proposals")
        .join(format!("{}.json", staged.proposal_id));
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    value["status"] = serde_json::json!(PROPOSAL_STATUS_APPLIED);
    value["transitions"] = serde_json::json!([{
        "from": PROPOSAL_STATUS_PENDING,
        "to": PROPOSAL_STATUS_APPLIED,
        "at": "2026-09-02T09:01:00Z",
        "by": "owner"
    }]);
    std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    let err = store
        .read_proposal("research", &staged.proposal_id)
        .unwrap_err();
    assert!(err.to_string().contains("legal lifecycle edge"), "{err}");
}

#[test]
fn stored_operation_or_preview_tampering_fails_closed() {
    let fixture = fixture("stored-content-tampering");
    write_registry(&fixture, "");
    let first = approved_claim(&fixture, "clm_a0000000000000000000000000000213", &[]);
    let second = approved_claim(&fixture, "clm_a0000000000000000000000000000214", &[]);
    let input = submission(
        &fixture,
        "tamper-content",
        source(&first.id),
        vec![ProposalOperation::LinkClaim {
            claim_id: first.id.clone(),
            subject: "alpha".into(),
        }],
    );
    let store = ProposalStore::new(fixture.paths.clone());
    let staged = store.stage_proposal("research", &input).unwrap();
    let path = fixture
        .paths
        .workspaces_dir
        .join("research/ontology/proposals")
        .join(format!("{}.json", staged.proposal_id));
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    value["operations"][0]["claim_id"] = serde_json::json!(second.id);
    std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    let err = store
        .read_proposal("research", &staged.proposal_id)
        .unwrap_err();
    assert!(err.to_string().contains("digest"), "{err}");
}

#[test]
fn proposal_base_digest_is_workspace_scoped() {
    let fixture = fixture("workspace-scoped-base");
    write_registry(&fixture, "");
    create_workspace(&fixture.paths, "other", &FixedClock::new(at())).unwrap();
    let research = proposal_base_digest(&fixture.paths, "research").unwrap();
    let other = proposal_base_digest(&fixture.paths, "other").unwrap();
    assert_ne!(research, other);
}

#[test]
fn malformed_or_cross_workspace_proposal_files_fail_closed() {
    let fixture = fixture("malformed-cross-workspace");
    write_registry(&fixture, "");
    let claim = approved_claim(&fixture, "clm_a0000000000000000000000000000206", &[]);
    let input = submission(
        &fixture,
        "malformed-proposal",
        source(&claim.id),
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "alpha-malformed".into(),
        }],
    );
    let store = ProposalStore::new(fixture.paths.clone());
    let staged = store.stage_proposal("research", &input).unwrap();
    let proposal_path = fixture
        .paths
        .workspaces_dir
        .join("research/ontology/proposals")
        .join(format!("{}.json", staged.proposal_id));
    let original = std::fs::read(&proposal_path).unwrap();
    std::fs::write(&proposal_path, b"not json\n").unwrap();
    let err = store
        .read_proposal("research", &staged.proposal_id)
        .unwrap_err();
    assert!(err.to_string().contains("malformed"), "{err}");
    std::fs::write(&proposal_path, &original).unwrap();

    create_workspace(&fixture.paths, "other", &FixedClock::new(at())).unwrap();
    let foreign_dir = fixture
        .paths
        .workspaces_dir
        .join("other/ontology/proposals");
    std::fs::create_dir_all(&foreign_dir).unwrap();
    std::fs::write(
        foreign_dir.join(format!("{}.json", staged.proposal_id)),
        &original,
    )
    .unwrap();
    let err = store
        .read_proposal("other", &staged.proposal_id)
        .unwrap_err();
    assert!(
        err.to_string().contains("workspace") && err.to_string().contains("malformed"),
        "{err}"
    );
}

#[test]
fn lifecycle_transitions_are_recorded_and_invalid_transitions_fail() {
    let fixture = fixture("transitions");
    write_registry(&fixture, "");
    let claim = approved_claim(&fixture, "clm_a0000000000000000000000000000207", &[]);
    let input = submission(
        &fixture,
        "transition-proposal",
        source(&claim.id),
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "alpha-transition".into(),
        }],
    );
    let store = ProposalStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let staged = store.stage_proposal("research", &input).unwrap();
    assert!(store
        .transition_proposal(
            "research",
            &staged.proposal_id,
            PROPOSAL_STATUS_APPLIED,
            "owner"
        )
        .is_err());
    let approved = store
        .transition_proposal(
            "research",
            &staged.proposal_id,
            PROPOSAL_STATUS_APPROVED,
            "owner",
        )
        .unwrap();
    assert_eq!(approved.status, PROPOSAL_STATUS_APPROVED);
    let applied = store
        .transition_proposal(
            "research",
            &staged.proposal_id,
            PROPOSAL_STATUS_APPLIED,
            "owner",
        )
        .unwrap();
    assert_eq!(applied.status, PROPOSAL_STATUS_APPLIED);
    let rolled_back = store
        .transition_proposal(
            "research",
            &staged.proposal_id,
            PROPOSAL_STATUS_ROLLED_BACK,
            "owner",
        )
        .unwrap();
    assert_eq!(rolled_back.status, PROPOSAL_STATUS_ROLLED_BACK);
    assert_eq!(rolled_back.transitions.len(), 3);
    assert!(rolled_back.transitions.iter().all(|transition| {
        transition.by == "owner" && !transition.at.is_empty() && transition.from != transition.to
    }));
}

#[test]
fn unknown_operation_and_unknown_envelope_fields_fail_before_staging() {
    let operation: Result<ProposalOperation, _> = serde_json::from_value(serde_json::json!({
        "op": "delete_subject",
        "slug": "alpha"
    }));
    assert!(operation.is_err());
    let unknown_operation_field: Result<ProposalOperation, _> =
        serde_json::from_value(serde_json::json!({
            "op": "add_subject",
            "slug": "gamma",
            "kind": "component",
            "unexpected": true
        }));
    assert!(unknown_operation_field.is_err());
    let envelope: Result<ProposalSubmission, _> = serde_json::from_value(serde_json::json!({
        "schema": PROPOSAL_SCHEMA_VERSION,
        "submission_key": "unknown-fields",
        "base_digest": "0".repeat(64),
        "operations": [],
        "unexpected": true
    }));
    assert!(envelope.is_err());
}
