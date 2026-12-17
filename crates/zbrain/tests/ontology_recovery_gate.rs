//! ONT-28 focused recovery and compatibility evidence across CLI/query, MCP and viewer.

use std::io::{Read, Write};
use std::net::TcpStream;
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
use zbrain::ontology_apply::OntologyApplyStore;
use zbrain::ontology_proposal::{
    proposal_base_digest, ProposalOperation, ProposalSource, ProposalStore, ProposalSubmission,
    PROPOSAL_SCHEMA_VERSION, PROPOSAL_STATUS_ROLLED_BACK,
};
use zbrain::paths::{Options, Paths};
use zbrain::query::{trusted_query, TrustedQueryOptions, QUERY_STATUS_GAP, QUERY_STATUS_READY};
use zbrain::view::Server;
use zbrain::workspace::create_workspace;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    dir: PathBuf,
    paths: Paths,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn at() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 4, 9, 0, 0).unwrap()
}

fn fixture(name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "zbrain-ontology-recovery-{}-{}-{name}",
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
    create_workspace(&paths, "secret", &FixedClock::new(at())).unwrap();
    Fixture { dir, paths }
}

fn workspace_file(fixture: &Fixture, workspace: &str, relative: &str) -> PathBuf {
    fixture.paths.workspaces_dir.join(workspace).join(relative)
}

fn write_registry(fixture: &Fixture, workspace: &str) {
    let ontology = workspace_file(fixture, workspace, "ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    std::fs::write(
        ontology.join("subjects.yaml"),
        "version: 1\nsubjects:\n  alpha:\n    kind: system\n",
    )
    .unwrap();
}

fn approve(
    fixture: &Fixture,
    workspace: &str,
    id: &str,
    title: &str,
    body: &str,
    about: &[&str],
) -> Claim {
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let draft = store
        .write_draft(
            workspace,
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: id.into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: title.into(),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-09-04T09:00:00Z".into(),
                created_by: "owner".into(),
                body: format!("{body}\n"),
                about: about.iter().map(|value| value.to_string()).collect(),
                ..Claim::default()
            },
        )
        .unwrap();
    store.approve(workspace, &draft.id).unwrap()
}

fn stage(
    fixture: &Fixture,
    workspace: &str,
    key: &str,
    claim_id: &str,
    operations: Vec<ProposalOperation>,
) -> zbrain::ontology_proposal::Proposal {
    let submission = ProposalSubmission {
        schema: PROPOSAL_SCHEMA_VERSION.into(),
        submission_key: key.into(),
        base_digest: proposal_base_digest(&fixture.paths, workspace).unwrap(),
        source: ProposalSource {
            agent: "recovery-gate".into(),
            claim_ids: vec![claim_id.into()],
            ..ProposalSource::default()
        },
        operations,
    };
    let staged = ProposalStore::new(fixture.paths.clone())
        .stage_proposal(workspace, &submission)
        .unwrap();
    ProposalStore::new(fixture.paths.clone())
        .read_proposal(workspace, &staged.proposal_id)
        .unwrap()
}

fn apply_proposal(
    fixture: &Fixture,
    workspace: &str,
    proposal: &zbrain::ontology_proposal::Proposal,
) {
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal(workspace, &proposal.id, &proposal.digest(), "owner")
        .unwrap();
    apply.apply_proposal(workspace, &proposal.id).unwrap();
}

fn ask(fixture: &Fixture, query: &str, ontology: bool) -> zbrain::query::TrustedQueryResponse {
    trusted_query(
        &fixture.paths,
        TrustedQueryOptions {
            workspace: "research".into(),
            query: query.into(),
            ontology,
            ..TrustedQueryOptions::default()
        },
    )
    .unwrap()
}

fn ids(response: &zbrain::query::TrustedQueryResponse) -> Vec<String> {
    response
        .claims
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|claim| claim.id.clone())
        .collect()
}

fn ontology_query(fixture: &Fixture, workspace: &str, subject: &str) -> serde_json::Value {
    let registry = ZbrainRegistry::new(fixture.paths.clone(), Box::new(FixedClock::new(at())));
    let result = registry
        .call_tool(
            "ontology_query",
            Some(&serde_json::json!({"workspace": workspace, "subject": subject})),
        )
        .unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    serde_json::from_str(&result.content[0].text).unwrap()
}

struct Reply {
    status: u16,
    body: String,
}

fn send(url: &str, method: &str, path: &str) -> Reply {
    let addr = url.strip_prefix("http://").unwrap();
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .unwrap();
    write!(stream, "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n").unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    Reply {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        body: body.into(),
    }
}

fn serve<T>(mut server: Server, f: impl FnOnce(&str) -> T) -> T {
    let url = server.listen().unwrap();
    let stop = server.stop_handle();
    let handle = std::thread::spawn(move || server.serve().unwrap());
    let out = f(&url);
    stop.store(true, Ordering::SeqCst);
    handle.join().unwrap();
    out
}

#[test]
fn legacy_workspace_without_ontology_reads_without_rewrites_across_surfaces() {
    let fixture = fixture("legacy");
    approve(
        &fixture,
        "research",
        "clm_a0000000000000000000000000000601",
        "Legacy Fact",
        "legacy compatibility token",
        &[],
    );
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    let registry_path = workspace_file(&fixture, "research", "ontology/subjects.yaml");
    assert!(!registry_path.exists());

    let plain = ask(&fixture, "legacy compatibility", false);
    assert_eq!(plain.status, QUERY_STATUS_READY);
    assert_eq!(ids(&plain), ["clm_a0000000000000000000000000000601"]);
    let opted_in = ask(&fixture, "legacy compatibility", true);
    assert_eq!(opted_in.status, QUERY_STATUS_READY);
    assert_eq!(ids(&opted_in), ["clm_a0000000000000000000000000000601"]);

    let query = ontology_query(&fixture, "research", "alpha");
    assert_eq!(query["matches"], serde_json::json!([]));
    assert_eq!(query["supporting_claims"], serde_json::json!([]));

    serve(Server::new(fixture.paths.clone()), |url| {
        let directory = send(url, "GET", "/w/research/ontology");
        assert_eq!(directory.status, 200);
        assert!(directory.body.contains("No ontology subjects"));
        let graph = send(url, "GET", "/w/research/ontology/graph");
        assert_eq!(graph.status, 200);
        assert!(graph.body.contains("No ontology relationships"));
        let proposals = send(url, "GET", "/w/research/ontology/proposals");
        assert_eq!(proposals.status, 200);
        assert!(proposals.body.contains("No ontology proposals"));
    });
    assert!(!registry_path.exists());
    assert!(!workspace_file(&fixture, "research", "ontology").exists());
}

#[test]
fn interrupted_rebuild_recovers_then_rollback_restores_without_workspace_leaks() {
    let fixture = fixture("roundtrip");
    write_registry(&fixture, "research");
    write_registry(&fixture, "secret");
    let research_claim = approve(
        &fixture,
        "research",
        "clm_a0000000000000000000000000000602",
        "Recovery Fact",
        "recovery gate token",
        &[],
    );
    approve(
        &fixture,
        "secret",
        "clm_b0000000000000000000000000000602",
        "Secret Recovery Fact",
        "secret recovery token",
        &[],
    );
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    IndexStore::new(fixture.paths.clone())
        .rebuild("secret")
        .unwrap();

    let interrupted = stage(
        &fixture,
        "research",
        "interrupted-rebuild",
        &research_claim.id,
        vec![ProposalOperation::AddAlias {
            subject: "alpha".into(),
            alias: "Recovered Alpha".into(),
        }],
    );
    let apply = OntologyApplyStore::new(fixture.paths.clone());
    apply
        .approve_proposal("research", &interrupted.id, &interrupted.digest(), "owner")
        .unwrap();
    let injected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let injected_in_hook = injected.clone();
    let hook_thread = std::thread::current().id();
    let registry_path = workspace_file(&fixture, "research", "ontology/subjects.yaml");
    zbrain::coordination::set_workspace_generation_test_hook(
        zbrain::coordination::WORKSPACE_GENERATION_HOOK_REBUILD_BEFORE_PUBLICATION,
        Some(Box::new(move || {
            if std::thread::current().id() != hook_thread {
                return;
            }
            if !injected_in_hook.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let mut bytes = std::fs::read(&registry_path).unwrap();
                bytes.extend_from_slice(b"# injected recovery race\n");
                std::fs::write(&registry_path, bytes).unwrap();
            }
        })),
    );
    let err = apply
        .apply_proposal("research", &interrupted.id)
        .unwrap_err();
    zbrain::coordination::set_workspace_generation_test_hook(
        zbrain::coordination::WORKSPACE_GENERATION_HOOK_REBUILD_BEFORE_PUBLICATION,
        None,
    );
    assert!(err.to_string().contains("index rebuild failed"), "{err}");
    assert!(trusted_query(
        &fixture.paths,
        TrustedQueryOptions {
            workspace: "research".into(),
            query: "recovery gate".into(),
            ..TrustedQueryOptions::default()
        },
    )
    .is_err());
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    assert_eq!(
        ask(&fixture, "recovery gate", false).status,
        QUERY_STATUS_READY
    );

    let pre_roundtrip_registry = std::fs::read(workspace_file(
        &fixture,
        "research",
        "ontology/subjects.yaml",
    ))
    .unwrap();
    let claim_path = workspace_file(
        &fixture,
        "research",
        &format!("wiki/{}", research_claim.path),
    );
    let pre_roundtrip_claim = std::fs::read(&claim_path).unwrap();
    let roundtrip = stage(
        &fixture,
        "research",
        "roundtrip-beta",
        &research_claim.id,
        vec![
            ProposalOperation::AddSubject {
                slug: "beta".into(),
                kind: "component".into(),
                aliases: vec![],
            },
            ProposalOperation::AddAlias {
                subject: "alpha".into(),
                alias: "Recovery Portal".into(),
            },
            ProposalOperation::AddRelation {
                subject: "beta".into(),
                relation: "part_of".into(),
                target: "alpha".into(),
            },
            ProposalOperation::LinkClaim {
                claim_id: research_claim.id.clone(),
                subject: "beta".into(),
            },
        ],
    );
    apply_proposal(&fixture, "research", &roundtrip);

    let secret_proposal = stage(
        &fixture,
        "secret",
        "secret-proposal",
        "clm_b0000000000000000000000000000602",
        vec![ProposalOperation::AddSubject {
            slug: "secret-only".into(),
            kind: "concept".into(),
            aliases: vec![],
        }],
    );
    assert_eq!(secret_proposal.workspace, "secret");

    let baseline = ask(&fixture, "recovery portal", false);
    assert_eq!(baseline.status, QUERY_STATUS_GAP);
    let expanded = ask(&fixture, "recovery portal", true);
    assert_eq!(expanded.status, QUERY_STATUS_READY);
    assert_eq!(ids(&expanded), vec![research_claim.id.clone()]);
    assert!(!ids(&expanded).contains(&"clm_b0000000000000000000000000000602".to_string()));

    let mcp = ontology_query(&fixture, "research", "Recovery Portal");
    assert_eq!(mcp["matches"], serde_json::json!(["alpha"]));
    assert!(mcp.to_string().contains(&research_claim.id));
    assert!(!mcp
        .to_string()
        .contains("clm_b0000000000000000000000000000602"));
    let wrong_workspace = ontology_query(&fixture, "secret", "Recovery Portal");
    assert_eq!(wrong_workspace["matches"], serde_json::json!([]));

    serve(Server::new(fixture.paths.clone()), |url| {
        let graph = send(url, "GET", "/w/research/ontology/graph");
        assert_eq!(graph.status, 200);
        assert!(graph.body.contains("beta"));
        assert!(graph.body.contains("part_of"));
        assert!(graph
            .body
            .contains(&format!("/w/research/claim/{}", research_claim.id)));
        assert!(!graph.body.contains("Secret Recovery Fact"));
        assert!(!graph.body.contains("clm_b0000000000000000000000000000602"));

        let proposals = send(url, "GET", "/w/research/ontology/proposals");
        assert_eq!(proposals.status, 200);
        assert!(proposals.body.contains(&roundtrip.id));
        assert!(!proposals.body.contains(&secret_proposal.id));
        assert!(!proposals.body.contains("secret-only"));
        assert!(!proposals.body.contains("Secret Recovery Fact"));

        let outside = send(url, "GET", "/w/secret/ontology/graph");
        assert_eq!(outside.status, 404);
    });

    let rolled_back = OntologyApplyStore::new(fixture.paths.clone())
        .rollback_proposal("research", &roundtrip.id)
        .unwrap();
    assert_eq!(rolled_back.status, PROPOSAL_STATUS_ROLLED_BACK);
    assert_eq!(
        std::fs::read(workspace_file(
            &fixture,
            "research",
            "ontology/subjects.yaml"
        ))
        .unwrap(),
        pre_roundtrip_registry
    );
    assert_eq!(std::fs::read(&claim_path).unwrap(), pre_roundtrip_claim);
    assert_eq!(
        ask(&fixture, "recovery portal", true).status,
        QUERY_STATUS_GAP
    );

    serve(Server::new(fixture.paths.clone()), |url| {
        let proposals = send(url, "GET", "/w/research/ontology/proposals");
        assert_eq!(proposals.status, 200);
        assert!(proposals.body.contains(PROPOSAL_STATUS_ROLLED_BACK));
        assert!(!proposals.body.contains("before_bytes_base64"));
    });
}

#[test]
fn transition_recovery_revalidates_each_target_before_overwrite() {
    let fixture = fixture("transition-race");
    let first = workspace_file(&fixture, "research", "aaa-transition.txt");
    let second = workspace_file(&fixture, "research", "zzz-transition.txt");
    std::fs::write(&first, b"first-before\n").unwrap();
    std::fs::write(&second, b"second-before\n").unwrap();
    zbrain::transition::write_pending_transition(
        &fixture.paths,
        "research",
        zbrain::transition::PendingTransition {
            operation_id: "txn_recovery_race".into(),
            kind: "ontology-apply".into(),
            workspace: "research".into(),
            targets: vec![
                zbrain::transition::PendingTransitionTarget {
                    path: "aaa-transition.txt".into(),
                    preimage_sha256: zbrain::transition::transition_sha256(b"first-before\n"),
                    target_sha256: zbrain::transition::transition_sha256(b"first-after\n"),
                    target_bytes: b"first-after\n".to_vec(),
                },
                zbrain::transition::PendingTransitionTarget {
                    path: "zzz-transition.txt".into(),
                    preimage_sha256: zbrain::transition::transition_sha256(b"second-before\n"),
                    target_sha256: zbrain::transition::transition_sha256(b"second-after\n"),
                    target_bytes: b"second-after\n".to_vec(),
                },
            ],
        },
    )
    .unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_in_hook = calls.clone();
    let hook_thread = std::thread::current().id();
    let second_in_hook = second.clone();
    zbrain::coordination::set_workspace_generation_test_hook(
        zbrain::coordination::WORKSPACE_GENERATION_HOOK_TRANSITION_BEFORE_TARGET_VALIDATION,
        Some(Box::new(move || {
            if std::thread::current().id() != hook_thread {
                return;
            }
            if calls_in_hook.fetch_add(1, Ordering::SeqCst) == 1 {
                std::fs::write(&second_in_hook, b"external-edit\n").unwrap();
            }
        })),
    );
    let err =
        zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap_err();
    zbrain::coordination::set_workspace_generation_test_hook(
        zbrain::coordination::WORKSPACE_GENERATION_HOOK_TRANSITION_BEFORE_TARGET_VALIDATION,
        None,
    );

    assert!(err.to_string().contains("preimage mismatch"), "{err}");
    assert_eq!(std::fs::read(&first).unwrap(), b"first-after\n");
    assert_eq!(std::fs::read(&second).unwrap(), b"external-edit\n");
    assert!(zbrain::transition::read_pending_transition(&fixture.paths, "research").is_ok());
}

#[test]
fn atomic_transition_replacement_restores_late_external_edit() {
    let fixture = fixture("transition-atomic-race");
    let target = workspace_file(&fixture, "research", "atomic-target.txt");
    std::fs::write(&target, b"before\n").unwrap();
    zbrain::transition::write_pending_transition(
        &fixture.paths,
        "research",
        zbrain::transition::PendingTransition {
            operation_id: "txn_atomic_race".into(),
            kind: "ontology-apply".into(),
            workspace: "research".into(),
            targets: vec![zbrain::transition::PendingTransitionTarget {
                path: "atomic-target.txt".into(),
                preimage_sha256: zbrain::transition::transition_sha256(b"before\n"),
                target_sha256: zbrain::transition::transition_sha256(b"after\n"),
                target_bytes: b"after\n".to_vec(),
            }],
        },
    )
    .unwrap();

    let hook_thread = std::thread::current().id();
    let target_in_hook = target.clone();
    zbrain::coordination::set_workspace_generation_test_hook(
        zbrain::coordination::WORKSPACE_GENERATION_HOOK_BEFORE_CANONICAL_WRITE,
        Some(Box::new(move || {
            if std::thread::current().id() == hook_thread {
                std::fs::write(&target_in_hook, b"external-edit\n").unwrap();
            }
        })),
    );
    let err =
        zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap_err();
    zbrain::coordination::set_workspace_generation_test_hook(
        zbrain::coordination::WORKSPACE_GENERATION_HOOK_BEFORE_CANONICAL_WRITE,
        None,
    );

    assert!(
        err.to_string()
            .contains("changed during atomic replacement"),
        "{err}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"external-edit\n");
    assert!(zbrain::transition::read_pending_transition(&fixture.paths, "research").is_ok());
}

fn transition_capture_path_for_test(
    fixture: &Fixture,
    workspace: &str,
    relative: &str,
    operation_id: &str,
) -> PathBuf {
    let root = std::fs::canonicalize(fixture.paths.workspaces_dir.join(workspace)).unwrap();
    let path = root.join(relative);
    let mut identity = operation_id.as_bytes().to_vec();
    identity.push(0);
    identity.extend_from_slice(path.as_os_str().as_encoded_bytes());
    let digest = zbrain::transition::transition_sha256(&identity);
    path.with_file_name(format!(".transition-{}.tmp", &digest[7..39]))
}

fn transition_delete_marker_path_for_test(
    fixture: &Fixture,
    workspace: &str,
    relative: &str,
    operation_id: &str,
) -> PathBuf {
    let root = std::fs::canonicalize(fixture.paths.workspaces_dir.join(workspace)).unwrap();
    let target = root.join(relative);
    let mut identity = operation_id.as_bytes().to_vec();
    identity.push(0);
    identity.extend_from_slice(b"delete");
    identity.push(0);
    identity.extend_from_slice(target.as_os_str().as_encoded_bytes());
    let digest = zbrain::transition::transition_sha256(&identity);
    root.join(".zbrain")
        .join(format!(".transition-delete-{}.committed", &digest[7..39]))
}

fn write_deletion_journal(fixture: &Fixture, operation_id: &str, relative: &str, before: &[u8]) {
    zbrain::transition::write_pending_transition(
        &fixture.paths,
        "research",
        zbrain::transition::PendingTransition {
            operation_id: operation_id.into(),
            kind: "ontology-rollback".into(),
            workspace: "research".into(),
            targets: vec![zbrain::transition::PendingTransitionTarget {
                path: relative.into(),
                preimage_sha256: zbrain::transition::transition_sha256(before),
                target_sha256: zbrain::transition::TRANSITION_PREIMAGE_MISSING.into(),
                target_bytes: Vec::new(),
            }],
        },
    )
    .unwrap();
}

#[test]
fn interrupted_atomic_deletion_recovers_or_preserves_conflicting_writes() {
    let fixture = fixture("delete-crash-recovery");
    let relative = "delete-target.txt";
    let operation = "txn_delete_crash";
    let target = workspace_file(&fixture, "research", relative);
    let capture = transition_capture_path_for_test(&fixture, "research", relative, operation);

    let marker = transition_delete_marker_path_for_test(&fixture, "research", relative, operation);

    write_deletion_journal(&fixture, operation, relative, b"before\n");
    std::fs::write(&capture, b"before\n").unwrap();
    std::fs::write(&marker, b"committed\n").unwrap();
    zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap();
    assert!(!target.exists());
    assert!(!capture.exists());
    assert!(!marker.exists());
    assert!(
        zbrain::transition::read_pending_transition(&fixture.paths, "research")
            .unwrap_err()
            .is_not_found()
    );

    write_deletion_journal(&fixture, operation, relative, b"before\n");
    std::fs::write(&capture, b"before\n").unwrap();
    let err =
        zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap_err();
    assert!(
        err.to_string().contains("before its deletion commit"),
        "{err}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"before\n");
    assert!(!capture.exists());
    let _ = std::fs::remove_file(
        zbrain::transition::pending_transition_path(&fixture.paths, "research").unwrap(),
    );
    let _ = std::fs::remove_file(&target);

    write_deletion_journal(&fixture, operation, relative, b"before\n");
    std::fs::write(&capture, b"before\n").unwrap();
    std::fs::write(&target, b"external-edit\n").unwrap();
    let err =
        zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap_err();
    assert!(err.to_string().contains("exists concurrently"), "{err}");
    assert_eq!(std::fs::read(&target).unwrap(), b"external-edit\n");
    assert_eq!(std::fs::read(&capture).unwrap(), b"before\n");
    let _ = std::fs::remove_file(
        zbrain::transition::pending_transition_path(&fixture.paths, "research").unwrap(),
    );
    let _ = std::fs::remove_file(&capture);
    let _ = std::fs::remove_file(&target);

    write_deletion_journal(&fixture, operation, relative, b"before\n");
    std::fs::write(&capture, b"external-edit\n").unwrap();
    let err =
        zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap_err();
    assert!(
        err.to_string().contains("captured content was restored"),
        "{err}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"external-edit\n");
    assert!(!capture.exists());
    let _ = std::fs::remove_file(
        zbrain::transition::pending_transition_path(&fixture.paths, "research").unwrap(),
    );
    let _ = std::fs::remove_file(&target);

    write_deletion_journal(&fixture, operation, relative, b"before\n");
    std::fs::write(&capture, b"before\n").unwrap();
    std::fs::write(&target, b"before\n").unwrap();
    let err =
        zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap_err();
    assert!(err.to_string().contains("exists concurrently"), "{err}");
    assert_eq!(std::fs::read(&target).unwrap(), b"before\n");
    assert_eq!(std::fs::read(&capture).unwrap(), b"before\n");
    let _ = std::fs::remove_file(
        zbrain::transition::pending_transition_path(&fixture.paths, "research").unwrap(),
    );
    let _ = std::fs::remove_file(&capture);
    let _ = std::fs::remove_file(&target);

    write_deletion_journal(&fixture, operation, relative, b"before\n");
    std::fs::write(&marker, b"committed\n").unwrap();
    std::fs::write(&target, b"before\n").unwrap();
    let err =
        zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap_err();
    assert!(err.to_string().contains("reappeared after"), "{err}");
    assert_eq!(std::fs::read(&target).unwrap(), b"before\n");
    assert!(marker.exists());
}

#[test]
fn interrupted_atomic_replacement_does_not_hide_captured_external_edit() {
    let fixture = fixture("replace-crash-capture");
    let relative = "replace-target.txt";
    let operation = "txn_replace_crash";
    let target = workspace_file(&fixture, "research", relative);
    let capture = transition_capture_path_for_test(&fixture, "research", relative, operation);
    std::fs::write(&target, b"after\n").unwrap();
    std::fs::write(&capture, b"external-edit\n").unwrap();
    zbrain::transition::write_pending_transition(
        &fixture.paths,
        "research",
        zbrain::transition::PendingTransition {
            operation_id: operation.into(),
            kind: "ontology-apply".into(),
            workspace: "research".into(),
            targets: vec![zbrain::transition::PendingTransitionTarget {
                path: relative.into(),
                preimage_sha256: zbrain::transition::transition_sha256(b"before\n"),
                target_sha256: zbrain::transition::transition_sha256(b"after\n"),
                target_bytes: b"after\n".to_vec(),
            }],
        },
    )
    .unwrap();

    let err =
        zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap_err();
    assert!(
        err.to_string()
            .contains("does not match a complete staged replacement"),
        "{err}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"after\n");
    assert_eq!(std::fs::read(&capture).unwrap(), b"external-edit\n");

    std::fs::write(&target, b"before\n").unwrap();
    let err =
        zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap_err();
    assert!(
        err.to_string()
            .contains("does not match a complete staged replacement"),
        "{err}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"before\n");
    assert_eq!(std::fs::read(&capture).unwrap(), b"external-edit\n");
}

#[test]
fn long_target_names_use_bounded_transition_captures() {
    let fixture = fixture("long-transition-name");
    let file_name = format!("{}.md", "a".repeat(220));
    let relative = file_name.as_str();
    let operation = "txn_long_name";
    let target = workspace_file(&fixture, "research", relative);
    std::fs::write(&target, b"before\n").unwrap();
    zbrain::transition::write_pending_transition(
        &fixture.paths,
        "research",
        zbrain::transition::PendingTransition {
            operation_id: operation.into(),
            kind: "ontology-apply".into(),
            workspace: "research".into(),
            targets: vec![zbrain::transition::PendingTransitionTarget {
                path: relative.into(),
                preimage_sha256: zbrain::transition::transition_sha256(b"before\n"),
                target_sha256: zbrain::transition::transition_sha256(b"after\n"),
                target_bytes: b"after\n".to_vec(),
            }],
        },
    )
    .unwrap();

    zbrain::transition::recover_pending_transition(&fixture.paths, "research").unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"after\n");
    assert!(!transition_capture_path_for_test(&fixture, "research", relative, operation).exists());
}
