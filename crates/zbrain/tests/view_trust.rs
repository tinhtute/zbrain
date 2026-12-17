//! The viewer's trust boundary, driven over its real HTTP socket: only
//! approved, verified, unexpired claims and the snapshots they cite are
//! reachable as trusted content, and only in the workspaces chosen at launch.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use base64::Engine as _;
use chrono::{TimeZone, Utc};
use sha2::{Digest, Sha256};

use zbrain::claims::{
    claim_verification_digest, render_claim_markdown, Claim, ClaimSource, ClaimStore,
    ClaimTransition, Contradiction, CLAIM_BASIS_EVIDENCE, CLAIM_BASIS_OWNER, CLAIM_STATUS_APPROVED,
    CLAIM_STATUS_DRAFT, CLAIM_TRANSITION_APPROVE, OKF_CLAIM_TYPE,
};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::evidence::{EvidenceStore, EvidenceValidator};
use zbrain::paths::{Options, Paths};
use zbrain::query::{trusted_query, TrustedQueryOptions};
use zbrain::view::{Server, SECURITY_POLICY};
use zbrain::workspace::create_workspace;

const LIVE: &str = "clm_00000000000000000000000000000001";
const DRAFT: &str = "clm_00000000000000000000000000000002";
const EXPIRED: &str = "clm_00000000000000000000000000000003";

struct Fixture {
    dir: PathBuf,
    paths: Paths,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn clock() -> FixedClock {
    FixedClock::new(Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap())
}

fn fixture(name: &str) -> Fixture {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "zbrain-view-trust-{}-{}-{name}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let mut paths = Paths::resolve(Options {
        cwd: Some(dir.join("project")),
        home_dir: Some(dir.clone()),
        runtime_dir: Some(dir.join(".zbrain")),
    })
    .unwrap();
    paths.key_dir = dir.join("xdg/zbrain-keys");
    ensure_config(&paths.config_file).unwrap();
    create_workspace(&paths, "research", &clock()).unwrap();
    create_workspace(&paths, "secret", &clock()).unwrap();
    zbrain::signing::KeyStore::init(&paths, Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap())
        .unwrap();
    Fixture { dir, paths }
}

fn add_evidence(fx: &Fixture, workspace: &str, name: &str, text: &str) -> String {
    let file = fx.dir.join(name);
    std::fs::write(&file, text).unwrap();
    EvidenceStore::new(fx.paths.clone())
        .add_file(
            workspace,
            &file,
            &format!("https://docs.example.test/{name}"),
            "text/plain",
            &clock(),
        )
        .unwrap()
        .id
}

fn claim(id: &str, title: &str, body: &str) -> Claim {
    Claim {
        claim_type: OKF_CLAIM_TYPE.into(),
        id: id.into(),
        tier: "projects".into(),
        status: CLAIM_STATUS_APPROVED.into(),
        title: title.into(),
        basis: CLAIM_BASIS_OWNER.into(),
        created_at: "2026-08-01T09:00:00Z".into(),
        created_by: "agent".into(),
        body: format!("{body}\n"),
        ..Claim::default()
    }
}

fn cite(fx: &Fixture, workspace: &str, claim: &mut Claim, evidence: &str) {
    let mut validator = EvidenceValidator::new(fx.paths.clone(), workspace).unwrap();
    validator.verify(evidence).unwrap();
    let origin = EvidenceStore::new(fx.paths.clone())
        .read(workspace, evidence)
        .unwrap()
        .origin;
    claim.basis = CLAIM_BASIS_EVIDENCE.into();
    claim.evidence_ids.push(evidence.into());
    claim.sources.push(ClaimSource {
        id: evidence.into(),
        resource: format!("evidence/sources/{evidence}/raw"),
        title: origin,
        digest: validator.snapshot_digest(evidence).unwrap().clone(),
        spans: Vec::new(),
    });
}

/// Writes canonical Markdown; an approved claim is signed like an approval.
fn write(fx: &Fixture, workspace: &str, mut claim: Claim) -> PathBuf {
    if claim.status == CLAIM_STATUS_APPROVED {
        claim.verified_at = "2026-08-01T09:00:00Z".into();
        claim.verified_by = "owner".into();
        claim.transitions = vec![ClaimTransition {
            kind: CLAIM_TRANSITION_APPROVE.into(),
            at: "2026-08-01T09:00:00Z".into(),
            by: "owner".into(),
            ..ClaimTransition::default()
        }];
        claim.verified_digest = claim_verification_digest(&claim).unwrap();
        let keys = zbrain::signing::KeyStore::open(&fx.paths).unwrap();
        zbrain::signing::sign_claim(&mut claim, workspace, &keys).unwrap();
    }
    let dir = fx
        .paths
        .workspaces_dir
        .join(workspace)
        .join("wiki")
        .join(&claim.tier);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{}.md", claim.id));
    std::fs::write(&path, render_claim_markdown(&claim).unwrap()).unwrap();
    path
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> &str {
        self.head
            .lines()
            .filter_map(|line| line.split_once(": "))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map_or("", |(_, value)| value)
    }
}

fn send(url: &str, method: &str, path: &str) -> Reply {
    let addr = url.strip_prefix("http://").unwrap();
    send_as(url, method, path, &format!("Host: {addr}\r\n"))
}

fn send_as(url: &str, method: &str, path: &str, headers: &str) -> Reply {
    let addr = url.strip_prefix("http://").unwrap();
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .unwrap();
    write!(stream, "{method} {path} HTTP/1.1\r\n{headers}\r\n").unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    Reply {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        head: head.into(),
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
fn api_refuses_claims_that_are_not_approved() {
    let fx = fixture("draft-api");
    let mut draft = claim(DRAFT, "Draft title", "DRAFT-BODY");
    draft.status = CLAIM_STATUS_DRAFT.into();
    write(&fx, "research", draft);
    write(&fx, "research", claim(LIVE, "Live title", "LIVE-BODY"));
    serve(Server::new(fx.paths.clone()), |url| {
        assert_eq!(send(url, "GET", &format!("/api/claim/{LIVE}")).status, 200);
        let reply = send(url, "GET", &format!("/api/claim/{DRAFT}"));
        assert_eq!(reply.status, 404, "{}", reply.body);
        assert!(!reply.body.contains("DRAFT-BODY"));
    });
}

#[test]
fn expired_claims_are_not_trusted_results() {
    let fx = fixture("expired");
    let mut old = claim(EXPIRED, "Old title", "EXPIRED-BODY");
    old.stale_after = "2026-08-02T00:00:00Z".into();
    let cited = add_evidence(&fx, "research", "old.txt", "ONLY-EXPIRED-CITES-THIS\n");
    cite(&fx, "research", &mut old, &cited);
    write(&fx, "research", old);
    serve(Server::new(fx.paths.clone()), |url| {
        for path in [
            "/".to_string(),
            "/api/claims".into(),
            format!("/api/claim/{EXPIRED}"),
            format!("/api/evidence/{cited}"),
        ] {
            let reply = send(url, "GET", &path);
            assert!(!reply.body.contains("EXPIRED-BODY"), "{path}");
            assert!(!reply.body.contains("ONLY-EXPIRED"), "{path}");
            assert!(!reply.body.contains("Old title"), "{path}");
            if path.len() > 12 {
                assert_eq!(reply.status, 404, "{path}");
            }
        }
    });
}

#[test]
fn evidence_is_served_only_when_a_verified_claim_cites_it() {
    let fx = fixture("uncited");
    let cited = add_evidence(&fx, "research", "cited.txt", "CITED-TEXT\n");
    let uncited = add_evidence(&fx, "research", "uncited.txt", "UNCITED-TEXT\n");
    let draft_cited = add_evidence(&fx, "research", "draft.txt", "DRAFT-CITED-TEXT\n");
    let mut live = claim(LIVE, "Live title", "LIVE-BODY");
    cite(&fx, "research", &mut live, &cited);
    write(&fx, "research", live);
    let mut draft = claim(DRAFT, "Draft title", "DRAFT-BODY");
    draft.status = CLAIM_STATUS_DRAFT.into();
    draft.basis = CLAIM_BASIS_EVIDENCE.into();
    draft.evidence_ids = vec![draft_cited.clone()];
    write(&fx, "research", draft);
    serve(Server::new(fx.paths.clone()), |url| {
        let ok = send(url, "GET", &format!("/api/evidence/{cited}"));
        assert_eq!(ok.status, 200);
        assert!(ok.body.contains("CITED-TEXT"));
        for id in [&uncited, &draft_cited] {
            let reply = send(url, "GET", &format!("/api/evidence/{id}"));
            assert_eq!(reply.status, 404, "{}", reply.body);
            assert!(!reply.body.contains("CITED-TEXT"), "{}", reply.body);
        }
    });
}

#[test]
fn read_failure_is_not_an_empty_result() {
    let fx = fixture("read-failure");
    write(&fx, "research", claim(LIVE, "Live title", "LIVE-BODY"));
    let wiki = fx.paths.workspaces_dir.join("research/wiki");
    std::fs::rename(&wiki, fx.dir.join("moved")).unwrap();
    serve(Server::new(fx.paths.clone()), |url| {
        for path in ["/", "/api/claims", &format!("/api/claim/{LIVE}")] {
            let reply = send(url, "GET", path);
            assert_eq!(reply.status, 500, "{path}: {}", reply.body);
            assert!(reply.body.contains("zbrain doctor"), "{path}");
            assert!(
                !reply.body.contains(fx.dir.to_str().unwrap()),
                "{path} leaks a filesystem path"
            );
        }
    });
}

/// Every page and API answer that can hold workspace content.
fn surfaces(workspace: &str) -> Vec<String> {
    let mut paths = vec![
        format!("/w/{workspace}/"),
        format!("/w/{workspace}/?q=body"),
        format!("/w/{workspace}/graph"),
        format!("/w/{workspace}/ontology"),
        format!("/w/{workspace}/ontology/graph"),
        format!("/w/{workspace}/ontology/proposals"),
    ];
    paths.extend(["claims", "workspace"].map(|name| format!("/api/{name}?workspace={workspace}")));
    paths
}

fn build_index(fx: &Fixture) {
    zbrain::index::IndexStore::new(fx.paths.clone())
        .rebuild("research")
        .unwrap();
}

#[test]
fn only_workspaces_chosen_at_launch_are_reachable() {
    let fx = fixture("allowlist");
    write(&fx, "research", claim(LIVE, "Live title", "LIVE-BODY"));
    let cited = add_evidence(&fx, "secret", "secret.txt", "SECRET-SOURCE\n");
    let mut hidden = claim(EXPIRED, "Secret title", "SECRET-BODY");
    cite(&fx, "secret", &mut hidden, &cited);
    write(&fx, "secret", hidden);
    let mut draft = claim(DRAFT, "Secret draft", "SECRET-DRAFT");
    draft.status = CLAIM_STATUS_DRAFT.into();
    write(&fx, "secret", draft);

    let shapes = |name: &str| {
        let mut paths = surfaces(name);
        paths.extend([
            format!("/w/{name}"),
            format!("/w/{name}/claim/{EXPIRED}"),
            format!("/w/{name}/drafts"),
            format!("/w/{name}/drafts/{DRAFT}"),
            format!("/w/{name}/evidence/{cited}"),
            format!("/api/claim/{EXPIRED}?workspace={name}"),
            format!("/api/evidence/{cited}?workspace={name}"),
        ]);
        paths
    };
    let server = Server::new(fx.paths.clone());
    // Changing the default after launch must not move a running viewer.
    let config = std::fs::read_to_string(&fx.paths.config_file).unwrap();
    let moved = config.replace("research", "secret");
    assert_ne!(config, moved);
    std::fs::write(&fx.paths.config_file, moved).unwrap();
    serve(server, |url| {
        for (hidden, missing) in shapes("secret").iter().zip(shapes("nowhere")) {
            let (a, b) = (send(url, "GET", hidden), send(url, "GET", &missing));
            assert_eq!(a.status, 404, "{hidden}");
            assert_eq!(a.body, b.body, "{hidden} tells that the workspace exists");
        }
        for path in ["/w/%73ecret/", "/w/research/../secret/", "/w/..%2fsecret/"] {
            assert_eq!(send(url, "GET", path).status, 404, "{path}");
        }
        for path in ["/", "/api/claims", "/w/research/"] {
            let reply = send(url, "GET", path);
            assert!(reply.body.contains("Live title"), "{path}");
            assert!(!reply.body.to_lowercase().contains("secret"), "{path}");
        }
        // An allowed workspace does not resolve the ids of another one.
        for path in [
            format!("/w/research/claim/{EXPIRED}"),
            format!("/w/research/evidence/{cited}"),
            format!("/api/claim/{EXPIRED}"),
            format!("/api/evidence/{cited}"),
        ] {
            assert_eq!(send(url, "GET", &path).status, 404, "{path}");
        }
    });

    let names = |list: &[&str]| list.iter().map(ToString::to_string).collect::<Vec<_>>();
    let launch =
        |list: &[&str]| Server::with_workspaces(fx.paths.clone(), &names(list), Arc::new(clock()));
    for wrong in ["nowhere", "../secret", ""] {
        assert!(launch(&["research", wrong]).is_err(), "{wrong:?}");
    }
    serve(launch(&["research", "secret"]).unwrap(), |url| {
        let path = format!("/w/secret/claim/{EXPIRED}");
        assert!(send(url, "GET", &path).body.contains("SECRET-BODY"));
        assert!(!send(url, "GET", "/").body.contains("SECRET-BODY"));
    });
}

#[test]
fn drafts_stay_on_their_own_labelled_pages() {
    let fx = fixture("drafts");
    write(&fx, "research", claim(LIVE, "Live title", "LIVE-BODY"));
    let mut draft = claim(DRAFT, "Draft title", "DRAFT-BODY");
    draft.status = CLAIM_STATUS_DRAFT.into();
    draft.conflicts_with = vec![LIVE.into()];
    write(&fx, "research", draft);
    build_index(&fx);
    serve(Server::new(fx.paths.clone()), |url| {
        let mut trusted = surfaces("research");
        trusted.extend([
            "/".to_string(),
            "/w/research/?q=DRAFT-BODY".into(),
            format!("/w/research/claim/{LIVE}"),
            format!("/w/research/claim/{DRAFT}"),
            format!("/w/research/evidence/{DRAFT}"),
        ]);
        for path in trusted {
            let reply = send(url, "GET", &path);
            assert!(!reply.body.contains("Draft title"), "{path}");
            assert!(!reply.body.contains(">DRAFT-BODY"), "{path}");
        }
        for path in ["/w/research/drafts", &format!("/w/research/drafts/{DRAFT}")] {
            let reply = send(url, "GET", path);
            assert_eq!(reply.status, 200, "{path}");
            assert!(reply.body.contains("DRAFT-BODY"), "{path}");
            assert!(reply.body.contains("Not approved"), "{path}");
        }
        assert_eq!(
            send(url, "GET", &format!("/w/research/drafts/{LIVE}")).status,
            404
        );
    });
}

#[test]
fn claims_that_fail_verification_are_counted_and_never_shown() {
    let fx = fixture("tampered");
    write(&fx, "research", claim(LIVE, "Live title", "LIVE-BODY"));
    let path = write(&fx, "research", claim(EXPIRED, "Edited title", "BEFORE"));
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("BEFORE", "TAMPERED-BODY")).unwrap();
    let cited = add_evidence(&fx, "research", "cited.txt", "CITED-TEXT\n");
    let mut rests = claim(DRAFT, "Broken source title", "BROKEN-SOURCE");
    cite(&fx, "research", &mut rests, &cited);
    write(&fx, "research", rests);
    let raw = fx
        .paths
        .workspaces_dir
        .join(format!("research/evidence/sources/{cited}/raw"));
    std::fs::remove_file(&raw).unwrap();
    std::fs::write(&raw, "CHANGED-TEXT\n").unwrap();
    serve(Server::new(fx.paths.clone()), |url| {
        let mut paths = surfaces("research");
        paths.extend([
            format!("/w/research/claim/{EXPIRED}"),
            format!("/w/research/claim/{DRAFT}"),
            format!("/w/research/evidence/{cited}"),
            format!("/api/claim/{EXPIRED}"),
            format!("/api/evidence/{cited}"),
            "/w/research/drafts".into(),
        ]);
        for path in paths {
            let reply = send(url, "GET", &path);
            for text in [
                "TAMPERED-BODY",
                "Edited title",
                "BROKEN-SOURCE",
                "Broken source title",
                "CITED-TEXT",
                "CHANGED-TEXT",
            ] {
                assert!(!reply.body.contains(text), "{path} shows {text}");
            }
        }
        let home = send(url, "GET", "/");
        assert!(home.body.contains("2 files failed verification"));
        assert!(home.body.contains("Live title"));
    });
}

#[test]
fn a_termination_head_that_does_not_match_stops_every_page() {
    let fx = fixture("head");
    write(&fx, "research", claim(LIVE, "Live title", "LIVE-BODY"));
    let set = fx
        .paths
        .workspaces_dir
        .join("research/lifecycle/terminations.jsonl");
    std::fs::create_dir_all(set.parent().unwrap()).unwrap();
    std::fs::write(&set, "{}\n").unwrap();
    serve(Server::new(fx.paths.clone()), |url| {
        for path in [
            "/",
            "/w/research/graph",
            "/w/research/drafts",
            "/api/claims",
        ] {
            let reply = send(url, "GET", path);
            assert_eq!(reply.status, 500, "{path}");
            assert!(!reply.body.contains("Live title"), "{path}");
        }
    });
}

#[test]
fn search_needs_a_fresh_index_and_browsing_does_not() {
    let fx = fixture("stale-index");
    write(&fx, "research", claim(LIVE, "Live title", "LIVE-BODY"));
    let refused = |url: &str, why: &str| {
        let search = send(url, "GET", "/w/research/?q=live");
        assert_eq!(search.status, 200, "{why}");
        assert!(search.body.contains("Search is off"), "{why}");
        assert!(search.body.contains("zbrain reindex --workspace research"));
        assert!(!search.body.contains(" result for"), "{why}");
        assert!(!search.body.contains(" results for"), "{why}");
        let page = send(url, "GET", &format!("/w/research/claim/{LIVE}"));
        assert!(page.body.contains("LIVE-BODY"), "{why}");
    };
    serve(Server::new(fx.paths.clone()), |url| {
        refused(url, "missing");
        build_index(&fx);
        let fresh = send(url, "GET", "/w/research/?q=live");
        assert!(fresh.body.contains("1 result for"), "{}", fresh.body);
        assert!(!fresh.body.contains("Search is off"));

        write(&fx, "research", claim(EXPIRED, "Newer title", "NEWER-BODY"));
        refused(url, "stale");
        build_index(&fx);
        std::fs::write(fx.paths.indexes_dir.join("research.sqlite"), "not sqlite").unwrap();
        refused(url, "broken");
        build_index(&fx);
        std::fs::write(fx.paths.indexes_dir.join("research.dirty"), "").unwrap();
        refused(url, "dirty");
    });
}

/// Every file and directory under the fixture, with file contents.
fn snapshot(fx: &Fixture) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(dir: &std::path::Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
                out.push((path, Vec::new()));
            } else {
                let bytes = std::fs::read(&path).unwrap();
                out.push((path, bytes));
            }
        }
    }
    let mut out = Vec::new();
    walk(&fx.dir, &mut out);
    out.sort();
    out
}

#[test]
fn a_search_miss_writes_nothing() {
    let fx = fixture("miss");
    write(&fx, "research", claim(LIVE, "Live title", "LIVE-BODY"));
    build_index(&fx);
    let before = snapshot(&fx);
    serve(Server::new(fx.paths.clone()), |url| {
        let miss = send(url, "GET", "/w/research/?q=zebra");
        assert!(miss.body.contains("No approved claim matches"));
        let unusable = send(url, "GET", "/w/research/?q=%22%2A%28%3A");
        assert_eq!(unusable.status, 200);
        assert!(unusable.body.contains("Use a word or a number"));
        let markup = send(
            url,
            "GET",
            "/w/research/?q=%3Cscript%3Ealert(1)%3C/script%3E",
        );
        assert!(!markup.body.contains("<script"), "{}", markup.body);
        for path in surfaces("research") {
            send(url, "GET", &path);
        }
    });
    let after = snapshot(&fx);
    let names = |all: &[(PathBuf, Vec<u8>)]| all.iter().map(|f| f.0.clone()).collect::<Vec<_>>();
    assert_eq!(names(&before), names(&after));
    assert!(before == after, "a file changed");
}

#[test]
fn graph_lines_are_relations_between_shown_claims() {
    let fx = fixture("graph");
    let base = "clm_00000000000000000000000000000004";
    let cited = add_evidence(&fx, "research", "cited.txt", "CITED-TEXT\n");
    let mut ground = claim(base, "Ground title", "Ground.");
    cite(&fx, "research", &mut ground, &cited);
    write(&fx, "research", ground);
    let mut live = claim(LIVE, "Live title", "Mentions Expired title in words only.");
    live.basis = zbrain::claims::CLAIM_BASIS_DERIVED.into();
    live.supporting_claim_ids = vec![base.into()];
    live.conflicts_with = vec![EXPIRED.into()];
    write(&fx, "research", live);
    let mut old = claim(EXPIRED, "Expired title", "Old.");
    old.stale_after = "2026-08-02T00:00:00Z".into();
    write(&fx, "research", old);
    serve(Server::new(fx.paths.clone()), |url| {
        let page = send(url, "GET", "/w/research/graph").body;
        let mut links: Vec<(&str, &str)> = page
            .split("<a href=\"#")
            .skip(1)
            .map(|part| {
                let (id, rest) = part.split_once('"').unwrap();
                (id, rest.split('"').nth(1).unwrap())
            })
            .collect();
        links.sort_unstable();
        let mut expected = vec![
            (LIVE, "supports"),
            (base, "supports"),
            (base, "cites"),
            (cited.as_str(), "cites"),
        ];
        expected.sort_unstable();
        assert_eq!(links, expected);
        assert!(!page.contains(EXPIRED));
    });
}

#[test]
fn one_pinned_script_runs_and_only_on_the_graph_page() {
    let fx = fixture("csp");
    let mut hostile = claim(
        LIVE,
        "<script>alert(1)</script>",
        "<script>alert(2)</script>\n\n<img src=x onerror=alert(3)>\n\n[x](javascript:alert(4))",
    );
    let cited = add_evidence(&fx, "research", "x.txt", "<script>alert(5)</script>\n");
    cite(&fx, "research", &mut hostile, &cited);
    write(&fx, "research", hostile);
    build_index(&fx);
    serve(Server::new(fx.paths.clone()), |url| {
        let script = send(url, "GET", "/graph.js");
        let hash = format!(
            "sha256-{}",
            base64::engine::general_purpose::STANDARD.encode(Sha256::digest(&script.body))
        );
        let graph = send(url, "GET", "/w/research/graph");
        assert_eq!(
            graph.header("Content-Security-Policy"),
            format!("default-src 'self'; script-src '{hash}'; object-src 'none'")
        );
        let tag = format!("<script src=\"/graph.js\" integrity=\"{hash}\" defer></script>");
        assert_eq!(graph.body.matches(&tag).count(), 1);
        assert_eq!(graph.body.matches("<script").count(), 1);
        for banned in [
            "eval(",
            "new Function",
            "innerHTML",
            "fetch(",
            "import(",
            "://",
        ] {
            assert!(!script.body.contains(banned), "graph.js has {banned}");
        }

        let mut others = surfaces("research");
        others.retain(|path| !path.ends_with("/graph"));
        others.extend([
            "/".to_string(),
            format!("/w/research/claim/{LIVE}"),
            format!("/w/research/evidence/{cited}"),
            "/w/research/drafts".into(),
            "/w/research/graph/".into(),
            "/w/research/nothing".into(),
            "/w/nowhere/graph".into(),
            "/w/secret/graph".into(),
            "/graph.js".into(),
            "/graph.css".into(),
            "/style.css".into(),
            "/icon.svg".into(),
            "/nothing".into(),
        ]);
        for path in &others {
            let reply = send(url, "GET", path);
            assert_eq!(
                reply.header("Content-Security-Policy"),
                SECURITY_POLICY,
                "{path}"
            );
            if reply.header("Content-Type").starts_with("text/html") {
                assert!(!reply.body.contains("<script"), "{path}");
            }
        }
        others.push("/w/research/graph".into());
        for path in others {
            let reply = send(url, "GET", &path);
            assert_eq!(reply.header("X-Content-Type-Options"), "nosniff", "{path}");
            assert_eq!(reply.header("Access-Control-Allow-Origin"), "", "{path}");
            if !reply.header("Content-Type").starts_with("text/html") {
                continue;
            }
            for tag in reply.body.split('<').skip(1) {
                let tag = tag.split('>').next().unwrap();
                assert!(!tag.contains(" on"), "{path} has a handler: <{tag}>");
                assert!(!tag.contains(" style="), "{path}: <{tag}>");
                assert!(!tag.contains("javascript:"), "{path}: <{tag}>");
                assert!(!tag.contains("src=\"http"), "{path}: <{tag}>");
            }
        }
    });
}

#[test]
fn every_page_keeps_the_host_and_method_rules() {
    let fx = fixture("surface");
    write(&fx, "research", claim(LIVE, "Live title", "LIVE-BODY"));
    serve(Server::new(fx.paths.clone()), |url| {
        assert!(url.starts_with("http://127.0.0.1:"));
        let port = url.rsplit(':').next().unwrap();
        for path in surfaces("research") {
            let rebound = format!("Host: evil.example:{port}\r\n");
            assert_eq!(send_as(url, "GET", &path, &rebound).status, 421, "{path}");
            assert_eq!(send_as(url, "GET", &path, "").status, 400, "{path}");
            for method in ["POST", "PUT", "DELETE", "OPTIONS"] {
                assert_eq!(send(url, method, &path).status, 405, "{method} {path}");
            }
            let (get, head) = (send(url, "GET", &path), send(url, "HEAD", &path));
            assert_eq!(get.head, head.head, "{path}");
            assert!(head.body.is_empty(), "{path}");
        }
    });
}

fn assert_shown_like_ask(fx: &Fixture, name: &str, blocked: bool) {
    let answer = trusted_query(
        &fx.paths,
        TrustedQueryOptions {
            workspace: "research".into(),
            query: "Live title".into(),
            ..TrustedQueryOptions::default()
        },
    )
    .unwrap();
    let expected = if blocked { "blocked" } else { "ready" };
    assert_eq!(answer.status, expected, "{name}: ask");
    serve(Server::new(fx.paths.clone()), |url| {
        let page = send(url, "GET", &format!("/w/research/claim/{LIVE}")).body;
        assert!(page.contains("LIVE-BODY"), "{name}");
        let notice = page.contains("This claim conflicts with another one");
        assert_eq!(notice, blocked, "{name}: notice");
        let list = send(url, "GET", "/w/research/").body;
        assert_eq!(
            list.contains("Unresolved conflict"),
            blocked,
            "{name}: list"
        );
        let graph = send(url, "GET", "/w/research/graph").body;
        let edge = graph.contains("data-relation=\"conflicts\"");
        assert_eq!(edge, blocked, "{name}: graph");
    });
}

#[test]
fn viewing_a_workspace_that_was_never_indexed_creates_nothing() {
    let fx = fixture("no-lock");
    write(&fx, "research", claim(LIVE, "Live title", "LIVE-BODY"));
    let control = fx.paths.workspaces_dir.join("research/.zbrain");
    if control.exists() {
        std::fs::remove_dir_all(&control).unwrap();
    }
    let before = snapshot(&fx);
    serve(Server::new(fx.paths.clone()), |url| {
        let mut paths = surfaces("research");
        paths.extend([
            "/".to_string(),
            "/w/research/drafts".into(),
            format!("/w/research/claim/{LIVE}"),
            format!("/api/claim/{LIVE}"),
        ]);
        for path in paths {
            assert_eq!(send(url, "GET", &path).status, 200, "{path}");
        }
        let search = send(url, "GET", "/w/research/?q=live");
        assert!(search.body.contains("Search is off"));
    });
    let names = |all: &[(PathBuf, Vec<u8>)]| all.iter().map(|f| f.0.clone()).collect::<Vec<_>>();
    let after = snapshot(&fx);
    assert_eq!(names(&before), names(&after));
    assert!(before == after, "a file changed");
}

/// The viewer says "`ask` answers blocked", so it must say it exactly when
/// `ask` does.
#[test]
fn a_conflict_is_shown_exactly_when_ask_is_blocked() {
    type Edit = fn(&mut Claim, &mut Claim);
    let cases: [(&str, bool, Edit); 6] = [
        ("declared", true, |live, other| {
            live.conflicts_with = vec![other.id.clone()];
        }),
        ("declared by the other side", true, |live, other| {
            other.conflicts_with = vec![live.id.clone()];
        }),
        ("heuristic only", false, |live, other| {
            live.contradicts = vec![Contradiction {
                claim_id: other.id.clone(),
                heuristic: "negation".into(),
            }];
        }),
        ("other is a draft", false, |live, other| {
            live.conflicts_with = vec![other.id.clone()];
            other.conflicts_with = vec![live.id.clone()];
            other.status = CLAIM_STATUS_DRAFT.into();
        }),
        ("other expired", false, |live, other| {
            live.conflicts_with = vec![other.id.clone()];
            other.conflicts_with = vec![live.id.clone()];
            other.stale_after = "2026-08-02T00:00:00Z".into();
        }),
        ("other does not exist", false, |live, other| {
            live.conflicts_with = vec!["clm_00000000000000000000000000000009".into()];
            other.title = "Unrelated".into();
        }),
    ];
    for (name, blocked, edit) in cases {
        let fx = fixture("conflict");
        let mut live = claim(LIVE, "Live title", "LIVE-BODY");
        let mut other = claim(EXPIRED, "Other title", "OTHER-BODY");
        edit(&mut live, &mut other);
        write(&fx, "research", live);
        write(&fx, "research", other);
        build_index(&fx);
        assert_shown_like_ask(&fx, name, blocked);
    }
}

#[test]
fn a_revoked_claim_ends_its_conflict_and_leaves_the_viewer() {
    let fx = fixture("revoked");
    let mut live = claim(LIVE, "Live title", "LIVE-BODY");
    live.conflicts_with = vec![EXPIRED.into()];
    write(&fx, "research", live);
    write(&fx, "research", claim(EXPIRED, "Other title", "OTHER-BODY"));
    build_index(&fx);
    assert_shown_like_ask(&fx, "before", true);
    let now = Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap();
    zbrain::termination::create_empty_head(
        &zbrain::signing::KeyStore::open(&fx.paths).unwrap(),
        &fx.paths.runtime_dir,
        "research",
        &fx.paths.workspaces_dir.join("research"),
        now,
    )
    .unwrap();
    ClaimStore::with_clock(fx.paths.clone(), Arc::new(clock()))
        .revoke("research", EXPIRED, "owner withdrew it")
        .unwrap();
    build_index(&fx);
    assert_shown_like_ask(&fx, "after", false);
    serve(Server::new(fx.paths.clone()), |url| {
        let mut paths = surfaces("research");
        paths.push(format!("/w/research/claim/{EXPIRED}"));
        paths.push(format!("/api/claim/{EXPIRED}"));
        for path in paths {
            assert!(
                !send(url, "GET", &path).body.contains("OTHER-BODY"),
                "{path}"
            );
        }
    });
}

#[test]
fn damaged_claims_are_never_shown_as_an_empty_workspace() {
    type Damage = fn(&str) -> String;
    let damages: [(&str, Damage); 3] = [
        ("cut short", |text| text[..60].to_string()),
        ("broken YAML", |text| {
            text.replacen("title: ", "title: [", 1)
        }),
        ("changed body", |text| text.replace("-BODY", "-EDITED")),
    ];
    for (name, damage) in damages {
        let fx = fixture("damaged");
        let files = [
            write(&fx, "research", claim(LIVE, "Live title", "LIVE-BODY")),
            write(&fx, "research", claim(EXPIRED, "Other title", "OTHER-BODY")),
        ];
        serve(Server::new(fx.paths.clone()), |url| {
            let failed = |count: usize, label: &str| {
                for path in ["/", "/w/research/graph"] {
                    let body = send(url, "GET", path).body;
                    assert!(body.contains(label), "{name}: {path} after {count}");
                    assert!(!body.contains("nothing to trust"), "{name}: {path}");
                    assert!(!body.contains("No approved claims yet"), "{name}: {path}");
                }
                let api = send(url, "GET", "/api/claims");
                let header = api.header("X-Zbrain-Failed-Files");
                assert_eq!(header, count.to_string(), "{name}");
            };
            let api = send(url, "GET", "/api/claims");
            assert_eq!(api.header("X-Zbrain-Failed-Files"), "0");
            for (at, (file, label)) in files
                .iter()
                .zip(["1 file failed verification", "2 files failed verification"])
                .enumerate()
            {
                let text = std::fs::read_to_string(file).unwrap();
                let damaged = damage(&text);
                assert_ne!(text, damaged, "{name}");
                std::fs::write(file, damaged).unwrap();
                failed(at + 1, label);
            }
            let home = send(url, "GET", "/").body;
            assert!(home.contains("No approved claim can be shown"), "{name}");
        });
    }
}

#[test]
fn an_expired_claim_is_not_reported_as_an_empty_workspace() {
    let fx = fixture("all-expired");
    let mut old = claim(EXPIRED, "Old title", "OLD-BODY");
    old.stale_after = "2026-08-02T00:00:00Z".into();
    write(&fx, "research", old);
    serve(Server::new(fx.paths.clone()), |url| {
        let home = send(url, "GET", "/").body;
        assert!(home.contains("No approved claim is current"));
        assert!(!home.contains("No approved claims yet"));
        assert!(!home.contains("OLD-BODY"));
    });
}
