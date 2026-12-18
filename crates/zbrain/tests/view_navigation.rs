//! The viewer's navigation, driven over its real HTTP socket: the header
//! workspace switcher lists exactly the workspaces chosen at launch, the
//! library sections are tabs that mark the current one, and the graph page
//! carries in-page Back and Forward that only move through browser history.
//! Synthetic fixtures in a temp dir only.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{TimeZone, Utc};

use zbrain::claims::{
    claim_verification_digest, render_claim_markdown, Claim, ClaimTransition, CLAIM_BASIS_OWNER,
    CLAIM_STATUS_APPROVED, CLAIM_TRANSITION_APPROVE, OKF_CLAIM_TYPE,
};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::paths::{Options, Paths};
use zbrain::view::Server;
use zbrain::workspace::create_workspace;

const RESEARCH: &str = "clm_00000000000000000000000000000001";
const TTDVKH: &str = "clm_00000000000000000000000000000002";
const SECRET: &str = "clm_00000000000000000000000000000003";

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
        "zbrain-view-navigation-{}-{}-{name}",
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
    for workspace in ["research", "ttdvkh", "secret"] {
        create_workspace(&paths, workspace, &clock()).unwrap();
    }
    zbrain::signing::KeyStore::init(&paths, Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap())
        .unwrap();
    let fx = Fixture { dir, paths };
    write(&fx, "research", RESEARCH, "Research title");
    write(&fx, "ttdvkh", TTDVKH, "Ttdvkh title");
    write(&fx, "secret", SECRET, "Hidden title");
    fx
}

/// Writes one approved claim, signed like an approval.
fn write(fx: &Fixture, workspace: &str, id: &str, title: &str) {
    let mut claim = Claim {
        claim_type: OKF_CLAIM_TYPE.into(),
        id: id.into(),
        tier: "projects".into(),
        status: CLAIM_STATUS_APPROVED.into(),
        title: title.into(),
        basis: CLAIM_BASIS_OWNER.into(),
        created_at: "2026-08-01T09:00:00Z".into(),
        created_by: "agent".into(),
        body: "Body.\n".into(),
        verified_at: "2026-08-01T09:00:00Z".into(),
        verified_by: "owner".into(),
        transitions: vec![ClaimTransition {
            kind: CLAIM_TRANSITION_APPROVE.into(),
            at: "2026-08-01T09:00:00Z".into(),
            by: "owner".into(),
            ..ClaimTransition::default()
        }],
        ..Claim::default()
    };
    claim.verified_digest = claim_verification_digest(&claim).unwrap();
    let keys = zbrain::signing::KeyStore::open(&fx.paths).unwrap();
    zbrain::signing::sign_claim(&mut claim, workspace, &keys).unwrap();
    let dir = fx
        .paths
        .workspaces_dir
        .join(workspace)
        .join("wiki")
        .join(&claim.tier);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{id}.md")),
        render_claim_markdown(&claim).unwrap(),
    )
    .unwrap();
}

fn launch(fx: &Fixture, names: &[&str]) -> Server {
    let names: Vec<String> = names.iter().map(ToString::to_string).collect();
    Server::with_workspaces(fx.paths.clone(), &names, Arc::new(clock())).unwrap()
}

struct Reply {
    status: u16,
    body: String,
}

fn get(url: &str, path: &str) -> Reply {
    let addr = url.strip_prefix("http://").unwrap();
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .unwrap();
    write!(stream, "GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n").unwrap();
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

/// The `<nav class="switcher">` block of a page.
fn switcher(body: &str) -> &str {
    let start = body
        .find("<nav class=\"switcher\"")
        .expect("page has a switcher");
    let end = start + body[start..].find("</nav>").unwrap();
    &body[start..end]
}

/// The `href`s of the workspace links in a switcher, in order.
fn workspace_links(block: &str) -> Vec<String> {
    block
        .split("<a href=\"")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap().to_string())
        .collect()
}

fn current_workspace(block: &str) -> Vec<String> {
    block
        .split("<a href=\"")
        .skip(1)
        .filter(|rest| {
            rest.split('>')
                .next()
                .unwrap()
                .contains("aria-current=\"true\"")
        })
        .map(|rest| rest.split('"').next().unwrap().to_string())
        .collect()
}

fn tabs(body: &str) -> &str {
    let start = body
        .find("<nav class=\"tabs\" aria-label=\"Library sections\">")
        .expect("page has section tabs");
    let end = start + body[start..].find("</nav>").unwrap();
    &body[start..end]
}

fn current_tab(block: &str) -> Vec<String> {
    block
        .split("<a href=\"")
        .skip(1)
        .filter(|rest| {
            rest.split('>')
                .next()
                .unwrap()
                .contains("aria-current=\"page\"")
        })
        .map(|rest| rest.split('"').next().unwrap().to_string())
        .collect()
}

#[test]
fn switcher_lists_exactly_the_workspaces_chosen_at_launch_on_every_page() {
    let fx = fixture("two");
    serve(launch(&fx, &["research", "ttdvkh"]), |url| {
        let pages = [
            ("/w/research/", "research", ""),
            ("/w/research/drafts", "research", "drafts"),
            ("/w/research/ontology", "research", "ontology"),
            ("/w/research/graph", "research", "graph"),
            (&*format!("/w/research/claim/{RESEARCH}"), "research", ""),
            ("/w/ttdvkh/", "ttdvkh", ""),
            ("/w/ttdvkh/drafts", "ttdvkh", "drafts"),
            ("/w/ttdvkh/graph", "ttdvkh", "graph"),
        ];
        for (path, current, section) in pages {
            let reply = get(url, path);
            assert_eq!(reply.status, 200, "{path}");
            let block = switcher(&reply.body);
            assert!(block.contains("aria-label=\"Workspaces\""), "{path}");
            // Each link keeps the section, so switching stays on the same tab.
            assert_eq!(
                workspace_links(block),
                [
                    format!("/w/research/{section}"),
                    format!("/w/ttdvkh/{section}")
                ],
                "{path}"
            );
            assert_eq!(
                current_workspace(block),
                [format!("/w/{current}/{section}")],
                "{path}"
            );
            assert!(!block.contains("Add a workspace"), "{path}");
            let lower = reply.body.to_lowercase();
            assert!(
                !lower.contains("secret"),
                "{path} names a workspace not chosen"
            );
            assert!(!lower.contains("hidden title"), "{path}");
        }
        // The switcher only links; the server still refuses what was not chosen.
        for path in ["/w/secret/", "/w/secret/graph", "/w/secret/drafts"] {
            assert_eq!(get(url, path).status, 404, "{path}");
        }
        // The not-found page keeps the switcher, with no workspace marked.
        let missing = get(url, "/w/secret/graph");
        let block = switcher(&missing.body);
        assert_eq!(workspace_links(block), ["/w/research/", "/w/ttdvkh/"]);
        assert!(current_workspace(block).is_empty());
        assert!(!missing.body.contains("<script"));
    });
}

#[test]
fn a_single_workspace_explains_how_to_open_another() {
    let fx = fixture("one");
    serve(launch(&fx, &["research"]), |url| {
        for path in ["/w/research/", "/w/research/graph", "/w/nowhere/"] {
            let reply = get(url, path);
            let block = switcher(&reply.body);
            assert_eq!(workspace_links(block).len(), 1, "{path}");
            assert!(
                block
                    .contains("<details class=\"switcher-add\"><summary>Add a workspace</summary>"),
                "{path}"
            );
            assert!(
                block.contains(
                    "<code>zbrain view --workspace research --workspace &lt;other&gt;</code>"
                ),
                "{path}"
            );
            assert!(!reply.body.to_lowercase().contains("ttdvkh"), "{path}");
        }
        assert_eq!(get(url, "/w/ttdvkh/").status, 404);
    });
}

#[test]
fn library_sections_are_tabs_that_mark_the_current_one() {
    let fx = fixture("tabs");
    serve(launch(&fx, &["research", "ttdvkh"]), |url| {
        for (path, current) in [
            ("/w/research/", "/w/research/"),
            (&*format!("/w/research/claim/{RESEARCH}"), "/w/research/"),
            ("/w/research/drafts", "/w/research/drafts"),
            ("/w/research/ontology", "/w/research/ontology"),
            ("/w/research/graph", "/w/research/graph"),
        ] {
            let reply = get(url, path);
            let block = tabs(&reply.body);
            assert_eq!(
                workspace_links(block),
                [
                    "/w/research/",
                    "/w/research/drafts",
                    "/w/research/ontology",
                    "/w/research/graph"
                ],
                "{path}"
            );
            assert_eq!(current_tab(block), [current], "{path}");
        }
        // The old four-column layout and its menu are gone from library pages,
        // and none of them runs a script.
        for path in ["/w/research/", "/w/research/drafts", "/w/research/ontology"] {
            let body = get(url, path).body;
            assert!(!body.contains("class=\"side\""), "{path}");
            assert!(!body.contains("class=\"menu\""), "{path}");
            assert!(!body.contains("<script"), "{path}");
            let header = body.find("<nav class=\"switcher\"").unwrap();
            let tabs_at = body.find("<nav class=\"tabs\"").unwrap();
            let frame = body.find("<div class=\"frame\">").unwrap();
            assert!(
                header < tabs_at && tabs_at < frame,
                "{path}: header, tabs, then reading"
            );
        }
    });
}

#[test]
fn layout_is_responsive_and_reading_first() {
    let fx = fixture("css");
    serve(launch(&fx, &["research"]), |url| {
        let style = get(url, "/style.css").body;
        for rule in [
            "@media (max-width: 900px)",
            ".tabs",
            ".switcher",
            ".frame",
            "aria-current",
        ] {
            assert!(style.contains(rule), "style.css has no {rule}");
        }
        assert!(
            !style.contains(".side"),
            "style.css keeps the old side column"
        );
        let graph = get(url, "/graph.css").body;
        for rule in ["#bar", "#history", "--bar", "@media"] {
            assert!(graph.contains(rule), "graph.css has no {rule}");
        }
    });
}

#[test]
fn graph_page_has_the_bar_and_history_controls_that_start_disabled() {
    let fx = fixture("graph");
    serve(launch(&fx, &["research", "ttdvkh"]), |url| {
        let body = get(url, "/w/research/graph").body;
        let bar = body.find("<div id=\"bar\">").expect("graph has the bar");
        let canvas = body.find("<canvas id=\"canvas\"").unwrap();
        assert!(bar < canvas, "the bar sits above the canvas");
        assert!(body[bar..canvas].contains("<nav class=\"switcher\""));
        assert!(body[bar..canvas].contains("<nav class=\"tabs\""));
        assert!(body.contains("<nav id=\"history\" aria-label=\"Graph history\">"));
        for id in ["go-back", "go-forward"] {
            let at = body
                .find(&format!("id=\"{id}\""))
                .unwrap_or_else(|| panic!("graph has #{id}"));
            let tag = &body[body[..at].rfind('<').unwrap()..at + body[at..].find('>').unwrap()];
            assert!(tag.starts_with("<button type=\"button\""), "#{id}: {tag}");
            assert!(tag.contains(" disabled"), "#{id} starts disabled: {tag}");
            assert!(tag.contains("aria-label="), "#{id}: {tag}");
        }
        assert_eq!(body.matches("<script").count(), 1);

        let script = get(url, "/graph.js").body;
        for needed in [
            "history.pushState(",
            "history.replaceState(",
            "history.back()",
            "history.forward()",
            "'popstate'",
            "state.path !== here",
            "go-back",
            "go-forward",
        ] {
            assert!(script.contains(needed), "graph.js has no {needed}");
        }
        // History is the only store: nothing persists outside the entry, and
        // nothing reaches another document.
        for banned in [
            "localStorage",
            "sessionStorage",
            "indexedDB",
            "document.cookie",
            "location.assign",
            "location.replace",
            "location.href = ",
            "history.go(",
            "'hashchange'",
        ] {
            assert!(!script.contains(banned), "graph.js has {banned}");
        }
    });
}
