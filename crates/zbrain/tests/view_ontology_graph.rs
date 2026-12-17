//! ONT-24 read-only advisory ontology relationship graph.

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
        "zbrain-view-ontology-graph-{}-{}-{name}",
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

fn write_subjects(fixture: &Fixture) {
    let dir = fixture.paths.workspaces_dir.join("research/ontology");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("subjects.yaml"),
        r#"version: 1
subjects:
  root-system:
    kind: system
  child-system:
    kind: component
    aliases: [Child Alias]
    part_of: [root-system]
    depends_on: [shared-concept]
  shared-concept:
    kind: concept
"#,
    )
    .unwrap();
}

fn approve(fixture: &Fixture, id: &str, title: &str, body: &str, about: &[&str]) -> Claim {
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let claim = store
        .write_draft(
            "research",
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
                about: about.iter().map(|value| value.to_string()).collect(),
                ..Claim::default()
            },
        )
        .unwrap();
    store.approve("research", &claim.id).unwrap()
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
fn relationship_graph_distinguishes_direction_and_hides_revoked_claims() {
    let fixture = fixture("relationships");
    write_subjects(&fixture);
    approve(
        &fixture,
        "clm_00000000000000000000000000000200",
        "Visible Child Fact",
        "VISIBLE-CLAIM-BODY",
        &["Child Alias"],
    );
    let revoked = approve(
        &fixture,
        "clm_00000000000000000000000000000201",
        "Revoked Root Fact",
        "REVOKED-CLAIM-BODY",
        &["root-system"],
    );
    zbrain::termination::create_empty_head(
        &zbrain::signing::KeyStore::open(&fixture.paths).unwrap(),
        &fixture.paths.runtime_dir,
        "research",
        &fixture.paths.workspaces_dir.join("research"),
        at(),
    )
    .unwrap();
    ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())))
        .revoke("research", &revoked.id, "owner withdrew it")
        .unwrap();
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();

    serve(Server::new(fixture.paths.clone()), |url| {
        let reply = send(url, "GET", "/w/research/ontology/graph");
        assert_eq!(reply.status, 200);
        assert!(reply
            .body
            .contains("<code>part_of</code> <strong>child-system</strong>"));
        assert!(reply.body.contains("</span> <strong>root-system</strong>"));
        assert!(reply
            .body
            .contains("<code>depends_on</code> <strong>child-system</strong>"));
        assert!(reply
            .body
            .contains("</span> <strong>shared-concept</strong>"));
        assert!(reply
            .body
            .contains("href=\"/w/research/claim/clm_00000000000000000000000000000200\""));
        assert!(reply.body.contains("Visible Child Fact"));
        assert!(!reply.body.contains("Revoked Root Fact"));
        assert!(!reply.body.contains("REVOKED-CLAIM-BODY"));
        assert!(!reply.body.contains("clm_00000000000000000000000000000201"));

        let provenance = send(url, "GET", "/w/research/graph");
        assert_eq!(provenance.status, 200);
        assert!(!provenance.body.contains("part_of"));
        assert!(!provenance.body.contains("depends_on"));
    });
}

#[test]
fn empty_relationship_graph_is_scoped_and_read_only() {
    let fixture = fixture("empty");
    serve(Server::new(fixture.paths.clone()), |url| {
        let reply = send(url, "GET", "/w/research/ontology/graph");
        assert_eq!(reply.status, 200);
        assert!(reply.body.contains("No ontology relationships"));
        assert!(reply.body.contains("advisory navigation metadata"));
        assert_eq!(send(url, "GET", "/w/secret/ontology/graph").status, 404);
        assert_eq!(send(url, "POST", "/w/research/ontology/graph").status, 405);
        let lock = fixture
            .paths
            .workspaces_dir
            .join("research/.zbrain/coordination.lock");
        assert!(!lock.symlink_metadata().is_ok());
        assert_eq!(send(url, "HEAD", "/w/research/ontology/graph").status, 200);
        assert!(!lock.symlink_metadata().is_ok());
    });
}

#[test]
fn indexed_read_requests_do_not_change_coordination_lock_metadata() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let fixture = fixture("lock-metadata");
    write_subjects(&fixture);
    approve(
        &fixture,
        "clm_00000000000000000000000000000210",
        "Readable Fact",
        "readable body",
        &["Child Alias"],
    );
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    let lock = fixture
        .paths
        .workspaces_dir
        .join("research/.zbrain/coordination.lock");
    let before = std::fs::metadata(&lock).unwrap();
    let before_state = (before.mode() & 0o777, before.ctime(), before.ctime_nsec());

    serve(Server::new(fixture.paths.clone()), |url| {
        for (method, path) in [
            ("GET", "/w/research/ontology/graph"),
            ("HEAD", "/w/research/ontology/graph"),
            ("GET", "/w/research/ontology/proposals"),
        ] {
            assert_eq!(send(url, method, path).status, 200);
        }
    });

    let after = std::fs::metadata(&lock).unwrap();
    assert_eq!(
        (after.mode() & 0o777, after.ctime(), after.ctime_nsec()),
        before_state
    );

    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o640)).unwrap();
    let before = std::fs::metadata(&lock).unwrap();
    let before_state = (before.mode() & 0o777, before.ctime(), before.ctime_nsec());
    serve(Server::new(fixture.paths.clone()), |url| {
        assert_eq!(send(url, "GET", "/w/research/ontology/graph").status, 200);
    });
    let after = std::fs::metadata(&lock).unwrap();
    assert_eq!(
        (after.mode() & 0o777, after.ctime(), after.ctime_nsec()),
        before_state
    );
}
