//! ONT-23 read-only ontology subject directory in the loopback viewer.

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
        "zbrain-view-ontology-{}-{}-{name}",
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

fn write_subjects(fixture: &Fixture, workspace: &str, text: &str) {
    let dir = fixture
        .paths
        .workspaces_dir
        .join(workspace)
        .join("ontology");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("subjects.yaml"), text).unwrap();
}

fn approve_about(fixture: &Fixture, workspace: &str, id: &str, about: &[&str]) {
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let claim = store
        .write_draft(
            workspace,
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: id.into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: "Subject Fact".into(),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-08-01T09:00:00Z".into(),
                created_by: "owner".into(),
                body: "subject fact\n".into(),
                about: about.iter().map(|value| value.to_string()).collect(),
                ..Claim::default()
            },
        )
        .unwrap();
    store.approve(workspace, &claim.id).unwrap();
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
fn empty_subject_directory_is_visible_and_scoped() {
    let fixture = fixture("empty");
    serve(Server::new(fixture.paths.clone()), |url| {
        let reply = send(url, "GET", "/w/research/ontology");
        assert_eq!(reply.status, 200);
        assert!(reply.body.contains("No ontology subjects"));
        assert!(reply.body.contains("advisory navigation metadata"));

        let outside = send(url, "GET", "/w/secret/ontology");
        assert_eq!(outside.status, 404);

        let write = send(url, "POST", "/w/research/ontology");
        assert_eq!(write.status, 405);

        let lock = fixture
            .paths
            .workspaces_dir
            .join("research/.zbrain/coordination.lock");
        assert!(!lock.symlink_metadata().is_ok());
        let head = send(url, "HEAD", "/w/research/ontology");
        assert_eq!(head.status, 200);
        assert!(!lock.symlink_metadata().is_ok());
    });
}

#[test]
fn subject_directory_counts_claims_and_escapes_malicious_labels() {
    let fixture = fixture("escaping");
    write_subjects(
        &fixture,
        "research",
        "version: 1\nsubjects:\n  deployment-system:\n    kind: system\n    aliases:\n      - <script>alert(1)</script>\n  unused-concept:\n    kind: concept\n",
    );
    approve_about(
        &fixture,
        "research",
        "clm_00000000000000000000000000000100",
        &["<script>alert(1)</script>"],
    );
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();

    serve(Server::new(fixture.paths.clone()), |url| {
        let reply = send(url, "GET", "/w/research/ontology");
        assert_eq!(reply.status, 200);
        assert!(reply.body.contains("deployment-system"));
        assert!(reply.body.contains("1 approved claim"));
        assert!(reply.body.contains("unused-concept"));
        assert!(reply.body.contains("0 approved claims"));
        assert!(!reply.body.contains("<script>alert(1)</script>"));
        assert!(reply.body.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(reply.body.contains("href=\"/w/research/ontology\""));
        assert!(reply
            .body
            .contains("href=\"#subject-detail-deployment-system\""));
        assert!(reply
            .body
            .contains("id=\"subject-detail-deployment-system\""));
        assert_eq!(
            reply
                .body
                .matches("id=\"in-list-deployment-system\"")
                .count(),
            1
        );
        assert!(reply.body.contains("class=\"show-document"));
    });
}

#[test]
fn stale_index_state_is_explicit_without_blocking_browsing() {
    let fixture = fixture("stale");
    write_subjects(
        &fixture,
        "research",
        "version: 1\nsubjects:\n  deployment-system:\n    kind: system\n    aliases: [deploy]\n",
    );
    approve_about(
        &fixture,
        "research",
        "clm_00000000000000000000000000000101",
        &["deploy"],
    );
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    write_subjects(
        &fixture,
        "research",
        "version: 1\nsubjects:\n  deployment-system:\n    kind: system\n    aliases: [deploy, rollout]\n",
    );

    serve(Server::new(fixture.paths.clone()), |url| {
        let reply = send(url, "GET", "/w/research/ontology");
        assert_eq!(reply.status, 200);
        assert!(reply.body.contains("missing, stale or unavailable"));
        assert!(reply.body.contains("deployment-system"));
        assert!(reply.body.contains("rollout"));
    });
}
