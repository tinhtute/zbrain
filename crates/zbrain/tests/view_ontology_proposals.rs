//! ONT-25 redacted read-only ontology proposal review.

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
use zbrain::ontology_discovery::{
    discovery_submission_key, DiscoveryStore, DEFAULT_BATCH_BYTE_LIMIT,
};
use zbrain::ontology_proposal::{
    proposal_base_digest, ProposalOperation, ProposalSource, ProposalStore, ProposalSubmission,
    PROPOSAL_SCHEMA_VERSION, PROPOSAL_STATUS_APPLIED, PROPOSAL_STATUS_APPROVED,
    PROPOSAL_STATUS_ROLLED_BACK,
};
use zbrain::paths::{Options, Paths};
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
    Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap()
}

fn fixture(name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "zbrain-view-ontology-proposals-{}-{}-{name}",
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
    create_workspace(&paths, "research", &FixedClock::new(at())).unwrap();
    create_workspace(&paths, "secret", &FixedClock::new(at())).unwrap();
    zbrain::signing::KeyStore::init(&paths, at()).unwrap();
    Fixture { dir, paths }
}

fn write_registry(fixture: &Fixture, workspace: &str) {
    let dir = fixture
        .paths
        .workspaces_dir
        .join(workspace)
        .join("ontology");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("subjects.yaml"),
        "version: 1\nsubjects:\n  alpha-system:\n    kind: system\n",
    )
    .unwrap();
}

fn approve(fixture: &Fixture, workspace: &str, id: &str, title: &str, body: &str) {
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let claim = store
        .write_draft(
            workspace,
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: id.into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: title.into(),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-08-01T09:00:00Z".into(),
                created_by: "owner".into(),
                body: format!("{body}\n"),
                ..Claim::default()
            },
        )
        .unwrap();
    store.approve(workspace, &claim.id).unwrap();
}

fn stage(
    fixture: &Fixture,
    workspace: &str,
    key: &str,
    claim_id: &str,
    operations: Vec<ProposalOperation>,
) -> String {
    let store = ProposalStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let result = store
        .stage_proposal(
            workspace,
            &ProposalSubmission {
                schema: PROPOSAL_SCHEMA_VERSION.into(),
                submission_key: key.into(),
                base_digest: proposal_base_digest(&fixture.paths, workspace).unwrap(),
                source: ProposalSource {
                    agent: "test-agent".into(),
                    claim_ids: vec![claim_id.into()],
                    ..ProposalSource::default()
                },
                operations,
            },
        )
        .unwrap();
    assert_eq!(result.status, "staged", "{result:?}");
    result.proposal_id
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
fn proposal_review_is_redacted_scoped_and_shows_stale_and_reverted_states() {
    let fixture = fixture("review");
    write_registry(&fixture, "research");
    write_registry(&fixture, "secret");
    approve(
        &fixture,
        "research",
        "clm_00000000000000000000000000000300",
        "Linked Claim Title",
        "LINKED-CLAIM-BODY",
    );
    approve(
        &fixture,
        "secret",
        "clm_00000000000000000000000000000301",
        "Secret Claim Title",
        "SECRET-CLAIM-BODY",
    );

    let stale_id = stage(
        &fixture,
        "research",
        "stale-proposal",
        "clm_00000000000000000000000000000300",
        vec![
            ProposalOperation::AddSubject {
                slug: "beta-system".into(),
                kind: "system".into(),
                aliases: vec!["Beta".into()],
            },
            ProposalOperation::AddRelation {
                subject: "beta-system".into(),
                relation: "part_of".into(),
                target: "alpha-system".into(),
            },
            ProposalOperation::LinkClaim {
                claim_id: "clm_00000000000000000000000000000300".into(),
                subject: "beta-system".into(),
            },
        ],
    );
    let rolled_id = stage(
        &fixture,
        "research",
        "rolled-proposal",
        "clm_00000000000000000000000000000300",
        vec![ProposalOperation::AddSubject {
            slug: "gamma-system".into(),
            kind: "system".into(),
            aliases: vec![],
        }],
    );
    let secret_id = stage(
        &fixture,
        "secret",
        "secret-proposal",
        "clm_00000000000000000000000000000301",
        vec![ProposalOperation::AddSubject {
            slug: "secret-system".into(),
            kind: "system".into(),
            aliases: vec![],
        }],
    );
    let store = ProposalStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    store
        .transition_proposal("research", &rolled_id, PROPOSAL_STATUS_APPROVED, "owner")
        .unwrap();
    store
        .transition_proposal("research", &rolled_id, PROPOSAL_STATUS_APPLIED, "owner")
        .unwrap();
    store
        .transition_proposal("research", &rolled_id, PROPOSAL_STATUS_ROLLED_BACK, "owner")
        .unwrap();
    approve(
        &fixture,
        "research",
        "clm_00000000000000000000000000000302",
        "Later Fact",
        "LATER-BODY",
    );
    std::fs::write(
        fixture
            .paths
            .workspaces_dir
            .join("research/ontology/subjects.yaml"),
        "version: 1\nsubjects:\n  alpha-system:\n    kind: system\n  beta-system:\n    kind: component\n",
    )
    .unwrap();

    let proposal_path = fixture
        .paths
        .workspaces_dir
        .join(format!("research/ontology/proposals/{stale_id}.json"));
    let before = std::fs::read(&proposal_path).unwrap();

    serve(Server::new(fixture.paths.clone()), |url| {
        let reply = send(url, "GET", "/w/research/ontology/proposals");
        assert_eq!(reply.status, 200);
        assert!(reply.body.contains(&stale_id));
        assert!(reply.body.contains(&rolled_id));
        assert!(!reply.body.contains(&secret_id));
        assert!(reply.body.contains("pending · stale"));
        assert!(reply.body.contains("rolled-back"));
        assert!(reply.body.contains("approved → applied"));
        assert!(reply.body.contains("applied → rolled-back"));
        assert!(reply.body.contains("link_claim"));
        assert!(reply.body.contains("clm_00000000000000000000000000000300"));
        assert!(reply.body.contains("Digest:"));
        assert!(reply.body.contains("subject_exists"));
        assert!(reply
            .body
            .contains("Current conflicts and validation issues"));
        assert!(!reply.body.contains("LINKED-CLAIM-BODY"));
        assert!(!reply.body.contains("Linked Claim Title"));
        assert!(!reply.body.contains("SECRET-CLAIM-BODY"));
        assert!(!reply.body.contains("before_bytes_base64"));
        assert!(!reply.body.contains("method=\"post\""));
        assert!(!reply.body.contains("method=\"POST\""));
        assert!(!reply.body.contains("<button"));
        assert!(!reply.body.contains(">Apply<"));
        assert_eq!(send(url, "GET", "/w/secret/ontology/proposals").status, 404);
        assert_eq!(
            send(url, "POST", "/w/research/ontology/proposals").status,
            405
        );
    });
    assert_eq!(std::fs::read(&proposal_path).unwrap(), before);
}

#[test]
fn empty_proposal_review_is_visible_without_writes() {
    let fixture = fixture("empty");
    serve(Server::new(fixture.paths.clone()), |url| {
        let reply = send(url, "GET", "/w/research/ontology/proposals");
        assert_eq!(reply.status, 200);
        assert!(reply.body.contains("No ontology proposals"));
        assert!(!reply.body.contains("method=\"post\""));
        assert!(!reply.body.contains("method=\"POST\""));
        assert!(!reply.body.contains("<button"));
        assert!(!reply.body.contains(">Apply<"));
        let lock = fixture
            .paths
            .workspaces_dir
            .join("research/.zbrain/coordination.lock");
        assert!(!lock.symlink_metadata().is_ok());
        assert_eq!(
            send(url, "HEAD", "/w/research/ontology/proposals").status,
            200
        );
        assert!(!lock.symlink_metadata().is_ok());
    });
}

#[test]
fn discovery_backed_review_recomputes_conflicts_after_acknowledgement_and_staleness() {
    let fixture = fixture("discovery-review");
    write_registry(&fixture, "research");
    approve(
        &fixture,
        "research",
        "clm_00000000000000000000000000000310",
        "Discovery Source",
        "DISCOVERY-SOURCE-BODY",
    );
    let claim_id = "clm_00000000000000000000000000000310";
    let discovery =
        DiscoveryStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let run = discovery
        .begin_discovery("research", DEFAULT_BATCH_BYTE_LIMIT)
        .unwrap();
    let batch = discovery
        .next_batch("research", &run.run_id)
        .unwrap()
        .batch
        .unwrap();
    let source = ProposalSource {
        campaign_id: run.run_id.clone(),
        batch_id: batch.batch_id.clone(),
        agent: "extractor".into(),
        claim_ids: vec![claim_id.into()],
    };
    let proposals =
        ProposalStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let staged = proposals
        .stage_proposal(
            "research",
            &ProposalSubmission {
                schema: PROPOSAL_SCHEMA_VERSION.into(),
                submission_key: discovery_submission_key(&run.run_id, &batch.batch_id),
                base_digest: proposal_base_digest(&fixture.paths, "research").unwrap(),
                source,
                operations: vec![ProposalOperation::AddSubject {
                    slug: "beta-system".into(),
                    kind: "system".into(),
                    aliases: vec![],
                }],
            },
        )
        .unwrap();
    discovery
        .acknowledge_batch(
            "research",
            &run.run_id,
            &batch.batch_id,
            &staged.proposal_id,
        )
        .unwrap();
    std::fs::write(
        fixture
            .paths
            .workspaces_dir
            .join("research/ontology/subjects.yaml"),
        "version: 1\nsubjects:\n  alpha-system:\n    kind: system\n  beta-system:\n    kind: component\n",
    )
    .unwrap();

    serve(Server::new(fixture.paths.clone()), |url| {
        let reply = send(url, "GET", "/w/research/ontology/proposals");
        assert_eq!(reply.status, 200);
        assert!(reply.body.contains(&staged.proposal_id));
        assert!(reply.body.contains("subject_exists"), "{}", reply.body);
        assert!(
            !reply
                .body
                .contains("semantic diff cannot be recomputed against the current workspace state"),
            "{}",
            reply.body
        );
        assert!(!reply.body.contains("DISCOVERY-SOURCE-BODY"));
    });
}

#[test]
fn indexed_review_requests_do_not_create_sqlite_wal_or_shm_files() {
    let fixture = fixture("indexed-readonly");
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    let index = fixture.paths.indexes_dir.join("research.sqlite");
    let wal = fixture.paths.indexes_dir.join("research.sqlite-wal");
    let shm = fixture.paths.indexes_dir.join("research.sqlite-shm");
    assert!(index.symlink_metadata().is_ok());
    assert!(!wal.symlink_metadata().is_ok());
    assert!(!shm.symlink_metadata().is_ok());

    serve(Server::new(fixture.paths.clone()), |url| {
        for method in ["GET", "HEAD"] {
            let reply = send(url, method, "/w/research/ontology/proposals");
            assert_eq!(reply.status, 200);
            assert!(!wal.symlink_metadata().is_ok(), "{method} created wal");
            assert!(!shm.symlink_metadata().is_ok(), "{method} created shm");
        }
    });
}
