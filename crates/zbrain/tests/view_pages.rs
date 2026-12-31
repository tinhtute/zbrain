//! Workspace page contract v1 over a real loopback viewer.
//!
//! Every fixture lives in a temp `ZBRAIN_HOME` with a temp owner key directory
//! and is built only through public crate APIs (`ClaimStore`, `EvidenceStore`,
//! `CampaignStore`, `ChallengeStore`, `KeyStore`): nothing here reads
//! `~/.zbrain` or `~/.config/zbrain-keys`, and no signed field is hand-written.
//!
//! The tests name the behaviour they prove: page set and headers, navigation,
//! knowledge + evidence detail, graph edges, campaign runs, the approval rail
//! (and what it must never print), empty states, the method/host guards, the
//! read-only guarantee, and escaping of hostile titles.

use std::collections::BTreeSet;
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{TimeZone, Utc};
use sha2::{Digest as _, Sha256};

use zbrain::approval::{ChallengePrepare, ChallengeStore, CHALLENGE_OPERATION_APPROVE};
use zbrain::assets::extract_bundled_assets;
use zbrain::campaign::{CampaignSpec, CampaignStore};
use zbrain::claims::{
    Claim, ClaimStore, CLAIM_BASIS_DERIVED, CLAIM_BASIS_EVIDENCE, CLAIM_BASIS_OWNER,
    CLAIM_STATUS_APPROVED, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE,
};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::evidence::EvidenceStore;
use zbrain::paths::{Options, Paths};
use zbrain::signing::KeyStore;
use zbrain::view::{Server, SECURITY_POLICY};
use zbrain::workspace::create_workspace;

const WORKSPACE: &str = "research";

const APPROVED_ID: &str = "clm_000000000000000000000000000000a1";
const SUPPORT_ID: &str = "clm_000000000000000000000000000000a2";
const DRAFT_ID: &str = "clm_000000000000000000000000000000a3";
const HOSTILE_ID: &str = "clm_000000000000000000000000000000a4";
/// Claim id a granted (already non-pending) challenge points at. It has no
/// canonical file on purpose: the rail must ignore the granted record either
/// way, and the claim id only has to satisfy the challenge validator.
const GRANTED_CHALLENGE_CLAIM_ID: &str = "clm_000000000000000000000000000000a5";

const APPROVED_TITLE: &str = "Deploy window";
const APPROVED_BODY: &str = "the deploy window is tuesday";
const SUPPORT_TITLE: &str = "Rollback plan";
const SUPPORT_BODY: &str = "rollback is manual";
const DRAFT_TITLE: &str = "Unreleased agent note";
const DRAFT_BODY: &str = "draft body must never be rendered";
const HOSTILE_TITLE: &str = "<img src=x onerror=1>";
const HOSTILE_BODY: &str = "hostile title body";
const EVIDENCE_MARKER: &str = "deploy freeze note for the tuesday window";
const UNREFERENCED_MARKER: &str = "captured but referenced by no claim";
const CAMPAIGN_DRAFT_TITLE: &str = "Campaign draft one";

const UNKNOWN_EVIDENCE_ID: &str = "evd_00000000000000000000000000000000";

/// The exact policy the page contract pins. Asserted once against the exported
/// constant so this file states the contract, not just the implementation.
const PINNED_CSP: &str = "default-src 'self'; script-src 'none'; object-src 'none'";

/// `(path, h1, nav item that must be aria-current)`.
const PAGES: [(&str, &str, &str); 5] = [
    ("/", "Dashboard", "/dashboard"),
    ("/dashboard", "Dashboard", "/dashboard"),
    ("/claims", "Knowledge", "/claims"),
    ("/graph", "Graph", "/graph"),
    ("/runs", "Runs", "/runs"),
];

const NAV_HREFS: [&str; 4] = ["/dashboard", "/claims", "/graph", "/runs"];

fn at() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap()
}

/// Named temp runtime for one test: `{dir}/.zbrain` is ZBRAIN_HOME and
/// `{dir}/xdg/zbrain-keys` is the owner key directory. Nothing is removed on
/// drop unless the test owns the directory guard.
struct Fixture {
    dir: PathBuf,
    paths: Paths,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    /// A configured runtime with a seeded workspace and an owner key, and no
    /// claims, evidence, runs or challenges.
    fn new(name: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "zbrain-view-pages-{}-{}-{name}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut paths = Paths::resolve(Options {
            cwd: Some(dir.join("project")),
            home_dir: Some(dir.clone()),
            runtime_dir: Some(dir.join(".zbrain")),
        })
        .unwrap();
        paths.key_dir = dir.join("xdg/zbrain-keys");
        ensure_config(&paths.config_file).unwrap();
        extract_bundled_assets(&paths).unwrap();
        let clock = FixedClock::new(at());
        // Key first: `workspace create` then signs the empty termination head,
        // so the fixture looks like a live owner-managed workspace.
        KeyStore::init(&paths, at()).unwrap();
        create_workspace(&paths, WORKSPACE, &clock).unwrap();
        Self { dir, paths }
    }

    fn claim_store(&self) -> ClaimStore {
        ClaimStore::with_clock(self.paths.clone(), Arc::new(FixedClock::new(at())))
    }

    /// Writes a claim as a draft so the store signs nothing by hand, then
    /// approves it through the public approve path.
    fn approve(&self, claim: Claim) -> Claim {
        let store = self.claim_store();
        let created = store.write_draft(WORKSPACE, claim).unwrap();
        store.approve(WORKSPACE, &created.id).unwrap()
    }

    /// Input file for evidence capture, kept outside the runtime dir so the
    /// read-only snapshot only sees what zbrain wrote.
    fn source_file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dir.join("fixtures").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn add_evidence(&self, name: &str, text: &str) -> zbrain::evidence::Evidence {
        let source = self.source_file(name, text);
        EvidenceStore::new(self.paths.clone())
            .add_file(
                WORKSPACE,
                &source,
                &format!("file://{name}"),
                "text/plain",
                &FixedClock::new(at()),
            )
            .unwrap()
    }
}

/// Ids the page assertions need, all produced by the public APIs.
struct Ids {
    evidence: String,
    unreferenced_evidence: String,
    run: String,
    pending_challenge: String,
    pending_action_digest: String,
    granted_challenge: String,
    granted_token_sha256: String,
    granted_sig: String,
    granted_key_id: String,
}

fn claim(id: &str, title: &str, body: &str, basis: &str) -> Claim {
    Claim {
        claim_type: OKF_CLAIM_TYPE.to_string(),
        id: id.to_string(),
        tier: "projects".to_string(),
        status: CLAIM_STATUS_DRAFT.to_string(),
        title: title.to_string(),
        basis: basis.to_string(),
        created_at: "2026-08-01T09:00:00Z".to_string(),
        created_by: "owner".to_string(),
        body: format!("{body}\n"),
        ..Claim::default()
    }
}

/// A workspace with one evidence-backed approved claim, one approved claim
/// supporting it, one draft, one hostile-titled approved claim, one campaign
/// run with a submitted and a pending draft, one pending and one granted
/// approval challenge.
fn populated(name: &str) -> (Fixture, Ids) {
    let fixture = Fixture::new(name);

    let evidence = fixture.add_evidence("deploy-freeze.txt", EVIDENCE_MARKER);
    let unreferenced = fixture.add_evidence("unreferenced.txt", UNREFERENCED_MARKER);

    let mut approved = claim(
        APPROVED_ID,
        APPROVED_TITLE,
        APPROVED_BODY,
        CLAIM_BASIS_EVIDENCE,
    );
    approved.evidence_ids = vec![evidence.id.clone()];
    fixture.approve(approved);

    let mut support = claim(SUPPORT_ID, SUPPORT_TITLE, SUPPORT_BODY, CLAIM_BASIS_DERIVED);
    support.supporting_claim_ids = vec![APPROVED_ID.to_string()];
    fixture.approve(support);

    fixture.approve(claim(
        HOSTILE_ID,
        HOSTILE_TITLE,
        HOSTILE_BODY,
        CLAIM_BASIS_OWNER,
    ));

    fixture
        .claim_store()
        .write_draft(
            WORKSPACE,
            claim(DRAFT_ID, DRAFT_TITLE, DRAFT_BODY, CLAIM_BASIS_OWNER),
        )
        .unwrap();

    let campaigns =
        CampaignStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let spec = CampaignSpec {
        tier: "projects".to_string(),
        title: CAMPAIGN_DRAFT_TITLE.to_string(),
        basis: CLAIM_BASIS_OWNER.to_string(),
        ..CampaignSpec::default()
    };
    let mut second = spec.clone();
    second.title = "Campaign draft two".to_string();
    let run = campaigns
        .begin_campaign(WORKSPACE, &[spec, second])
        .unwrap();
    campaigns
        .submit_campaign_draft(WORKSPACE, &run.run_id, 0, "campaign body\n")
        .unwrap();

    let challenges = ChallengeStore::new(fixture.paths.clone());
    let pending = challenges
        .prepare(
            WORKSPACE,
            ChallengePrepare {
                workspace: WORKSPACE.to_string(),
                operation: CHALLENGE_OPERATION_APPROVE.to_string(),
                claim_id: DRAFT_ID.to_string(),
                ..ChallengePrepare::default()
            },
        )
        .unwrap();
    assert!(!pending.challenge.granted && !pending.challenge.consumed);

    let granted = challenges
        .prepare(
            WORKSPACE,
            ChallengePrepare {
                workspace: WORKSPACE.to_string(),
                operation: CHALLENGE_OPERATION_APPROVE.to_string(),
                claim_id: GRANTED_CHALLENGE_CLAIM_ID.to_string(),
                ..ChallengePrepare::default()
            },
        )
        .unwrap();
    let granted = challenges.grant(WORKSPACE, &granted.challenge.id).unwrap();
    assert!(!granted.challenge.token_sha256.is_empty());
    assert!(!granted.challenge.grant_sig.is_empty());

    let ids = Ids {
        evidence: evidence.id,
        unreferenced_evidence: unreferenced.id,
        run: run.run_id,
        pending_challenge: pending.challenge.id,
        pending_action_digest: pending.challenge.action_digest,
        granted_challenge: granted.challenge.id,
        granted_token_sha256: granted.challenge.token_sha256,
        granted_sig: granted.challenge.grant_sig,
        granted_key_id: granted.challenge.grant_key_id,
    };
    (fixture, ids)
}

// (0) Fixture: the harness is sound before any page assertion runs. The three
// approved claims are trusted by the same scan the viewer reads, the draft is
// not, the campaign run has one submitted and one pending draft, and the
// pending challenge is still open and carries no token hash.
#[test]
fn fixture_setup_yields_trusted_material_through_public_readers() {
    let (fixture, ids) = populated("fixture");
    let scan = fixture
        .claim_store()
        .scan_workspace_trusted(WORKSPACE)
        .unwrap();
    assert!(
        scan.invalid.is_empty(),
        "invalid claims: {:?}",
        scan.invalid
    );
    let seen: Vec<(&str, &str)> = scan
        .claims
        .iter()
        .map(|claim| (claim.id.as_str(), claim.status.as_str()))
        .collect();
    for expected in [APPROVED_ID, SUPPORT_ID, HOSTILE_ID] {
        assert!(
            seen.iter()
                .any(|(id, status)| *id == expected && *status == CLAIM_STATUS_APPROVED),
            "{expected} is not trusted in {seen:?}"
        );
    }
    assert!(
        seen.iter()
            .any(|(id, status)| *id == DRAFT_ID && *status == CLAIM_STATUS_DRAFT),
        "draft claim missing from {seen:?}"
    );

    let evidence = EvidenceStore::new(fixture.paths.clone())
        .read(WORKSPACE, &ids.evidence)
        .unwrap();
    assert_eq!(evidence.media_type, "text/plain");
    assert!(!evidence.sha256.is_empty());
    assert_eq!(
        SECURITY_POLICY, PINNED_CSP,
        "the page contract pins the CSP exactly"
    );

    let state = CampaignStore::new(fixture.paths.clone())
        .resume_campaign(WORKSPACE, &ids.run)
        .unwrap();
    assert_eq!(state.submitted, 1, "campaign submitted drafts");
    assert_eq!(state.pending, 1, "campaign pending drafts");

    let (pending, workspace) = ChallengeStore::new(fixture.paths.clone())
        .find_challenge(&ids.pending_challenge)
        .unwrap();
    assert_eq!(workspace, WORKSPACE);
    assert!(
        !pending.granted && !pending.consumed,
        "the pending challenge is already closed"
    );
    assert!(
        pending.token_sha256.is_empty(),
        "an ungranted challenge must persist no token hash"
    );
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Response {
    fn parse(raw: &[u8]) -> Self {
        let split = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map(|position| position + 4)
            .unwrap_or(raw.len());
        let head = String::from_utf8_lossy(&raw[..split]).into_owned();
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap_or(0);
        let mut headers = Vec::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
            }
        }
        Self {
            status,
            headers,
            body: raw[split..].to_vec(),
        }
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == &name.to_ascii_lowercase())
            .map(|(_, value)| value.as_str())
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// A real loopback [`Server`] on an ephemeral port; the serve thread is joined
/// on drop so a failing assertion never leaks it.
struct Viewer {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Viewer {
    fn start(paths: Paths) -> Self {
        let mut server = Server::new(paths);
        server.listen().expect("viewer binds loopback");
        let port = server.port();
        let stop = server.stop_handle();
        let handle = std::thread::spawn(move || {
            let _ = server.serve();
        });
        Self {
            port,
            stop,
            handle: Some(handle),
        }
    }

    fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    fn get(&self, path: &str) -> Response {
        let host = self.host();
        self.ask("GET", path, Some(&host))
    }

    fn ask(&self, method: &str, path: &str, host: Option<&str>) -> Response {
        // Readiness probe: accept() may not be reached yet under the parallel
        // test load, and a bound socket queues the handshake either way.
        let mut stream = None;
        for _ in 0..200 {
            match TcpStream::connect(("127.0.0.1", self.port)) {
                Ok(connected) => {
                    stream = Some(connected);
                    break;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        let mut stream = stream.expect("viewer did not accept a connection");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let host_line = host
            .map(|value| format!("Host: {value}\r\n"))
            .unwrap_or_default();
        let request = format!("{method} {path} HTTP/1.1\r\n{host_line}Connection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        Response::parse(&raw)
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn snippet(html: &str) -> String {
    const LIMIT: usize = 1500;
    let mut end = html.len().min(LIMIT);
    while end < html.len() && !html.is_char_boundary(end) {
        end += 1;
    }
    if end >= html.len() {
        html.to_string()
    } else {
        format!("{}…", &html[..end])
    }
}

fn assert_contains(html: &str, needle: &str, context: &str) {
    assert!(
        html.contains(needle),
        "{context}: expected {needle:?} in page:\n{}",
        snippet(html)
    );
}

/// Strict transport contract of every page: HTML, the one pinned CSP, and
/// nosniff so a proxied page cannot be sniffed as something else.
fn assert_page_headers(path: &str, response: &Response) {
    assert_eq!(
        response.header("content-type"),
        Some("text/html; charset=utf-8"),
        "{path} content type"
    );
    assert_eq!(
        response.header("content-security-policy"),
        Some(SECURITY_POLICY),
        "{path} CSP"
    );
    assert_eq!(
        response.header("x-content-type-options"),
        Some("nosniff"),
        "{path} nosniff"
    );
}

/// Exactly one nav item carries `aria-current="page"` and it is the current
/// page's item.
fn assert_current_nav(path: &str, html: &str, expected_href: &str) {
    let marker = "aria-current=\"page\"";
    let count = html.matches(marker).count();
    assert_eq!(
        count,
        1,
        "{path}: expected one aria-current, page:\n{}",
        snippet(html)
    );
    let at = html.find(marker).unwrap();
    let start = html[..at].rfind('<').expect("aria-current outside a tag");
    let end = html[at..].find('>').expect("unterminated nav tag") + at;
    let tag = &html[start..=end];
    assert!(
        tag.contains(&format!("href=\"{expected_href}\"")),
        "{path}: aria-current is on {tag:?}, expected href {expected_href:?}"
    );
}

// (1) Page set: five HTML pages, identical strict headers, the shared nav with
// the right current marker, and no script or inline style that the pinned CSP
// would block.
#[test]
fn workspace_pages_serve_html_with_strict_headers_nav_and_current_marker() {
    let (fixture, _ids) = populated("pages");
    let viewer = Viewer::start(fixture.paths.clone());
    for (path, heading, current) in PAGES {
        let response = viewer.get(path);
        assert_eq!(response.status, 200, "{path} status");
        assert_page_headers(path, &response);
        let html = response.text();
        assert_contains(&html, &format!("<h1>{heading}</h1>"), path);
        for href in NAV_HREFS {
            assert_contains(&html, &format!("href=\"{href}\""), path);
        }
        assert_current_nav(path, &html, current);
        let lowered = html.to_ascii_lowercase();
        assert!(
            !lowered.contains("<script"),
            "{path}: CSP forbids scripts but the page ships one:\n{}",
            snippet(&html)
        );
        assert!(
            !html.contains(" style="),
            "{path}: CSP forbids inline styles:\n{}",
            snippet(&html)
        );
        assert!(
            !lowered.contains("<style"),
            "{path}: a <style> block would only be blocked by CSP:\n{}",
            snippet(&html)
        );
    }
}

// (2) Navigation: nothing the dashboard links to is a dead end.
#[test]
fn every_absolute_link_on_the_dashboard_resolves() {
    let (fixture, _ids) = populated("nav");
    let viewer = Viewer::start(fixture.paths.clone());
    let html = viewer.get("/").text();
    let mut targets: BTreeSet<String> = BTreeSet::new();
    for chunk in html.split("href=\"").skip(1) {
        let Some(end) = chunk.find('"') else {
            continue;
        };
        let href = &chunk[..end];
        if !href.starts_with('/') {
            continue;
        }
        let path = href.split('#').next().unwrap_or("/").to_string();
        targets.insert(path);
    }
    assert!(
        !targets.is_empty(),
        "dashboard has no absolute link:\n{}",
        snippet(&html)
    );
    for href in NAV_HREFS {
        assert!(
            targets.contains(href),
            "dashboard nav lost {href:?}: {targets:?}"
        );
    }
    for target in &targets {
        let response = viewer.get(target);
        assert_eq!(
            response.status, 200,
            "dashboard links to {target:?} which answered {}",
            response.status
        );
    }
}

// (3) Knowledge: the approved claim renders, its evidence is one click away
// and the draft is never content.
#[test]
fn knowledge_page_lists_trusted_claim_and_links_referenced_evidence() {
    let (fixture, ids) = populated("knowledge");
    let viewer = Viewer::start(fixture.paths.clone());
    let claims = viewer.get("/claims");
    assert_eq!(claims.status, 200);
    let html = claims.text();
    assert_contains(&html, APPROVED_TITLE, "/claims");
    assert_contains(&html, APPROVED_BODY, "/claims");
    let link = format!("/evidence/{}", ids.evidence);
    assert_contains(&html, &format!("href=\"{link}\""), "/claims");

    let evidence = viewer.get(&link);
    assert_eq!(evidence.status, 200, "evidence detail {link}");
    assert_page_headers(&link, &evidence);
    assert_contains(&evidence.text(), EVIDENCE_MARKER, &link);

    for path in ["/", "/dashboard", "/claims", "/graph", "/runs"] {
        let page = viewer.get(path).text();
        assert!(
            !page.contains(DRAFT_TITLE),
            "draft title leaked on {path}:\n{}",
            snippet(&page)
        );
        assert!(
            !page.contains(DRAFT_BODY),
            "draft body leaked on {path}:\n{}",
            snippet(&page)
        );
    }
}

// (4) Evidence detail is scoped to trusted claims: an unreferenced id, an
// unknown id and an id smuggling a slash all 404 with the pinned body.
#[test]
fn evidence_detail_404s_for_unreferenced_and_unknown_ids() {
    let (fixture, ids) = populated("evidence-404");
    let viewer = Viewer::start(fixture.paths.clone());
    for id in [&ids.unreferenced_evidence, UNKNOWN_EVIDENCE_ID] {
        let path = format!("/evidence/{id}");
        let response = viewer.get(&path);
        assert_eq!(response.status, 404, "{path} must not render");
        assert_eq!(
            response.header("content-type"),
            Some("text/plain; charset=utf-8"),
            "{path} content type"
        );
        assert_eq!(response.text(), "404 page not found\n", "{path} body");
    }
    let escaped = viewer.get("/evidence/evd_bad%2Fid");
    assert_eq!(escaped.status, 404, "an id with a slash must not render");
    assert_eq!(
        viewer.get(&format!("/evidence/{}", ids.evidence)).status,
        200,
        "referenced evidence must render"
    );
}

// (5) Graph: the support edge is drawn with its class and both endpoints link
// back to their claim cards.
#[test]
fn graph_draws_support_edge_between_trusted_claims() {
    let (fixture, _ids) = populated("graph");
    let viewer = Viewer::start(fixture.paths.clone());
    let response = viewer.get("/graph");
    assert_eq!(response.status, 200);
    let html = response.text();
    assert_contains(&html, "class=\"edge edge-support\"", "/graph");
    assert_contains(&html, &format!("href=\"/claims#{APPROVED_ID}\""), "/graph");
    assert_contains(&html, &format!("href=\"/claims#{SUPPORT_ID}\""), "/graph");
    assert_contains(&html, APPROVED_TITLE, "/graph");
}

// (6) Runs: the campaign run id and its timeline (one submitted, one pending
// draft) are rendered.
#[test]
fn runs_page_shows_campaign_run_id_and_timeline_steps() {
    let (fixture, ids) = populated("runs");
    let viewer = Viewer::start(fixture.paths.clone());
    let response = viewer.get("/runs");
    assert_eq!(response.status, 200);
    let html = response.text();
    assert_contains(&html, &ids.run, "/runs");
    assert_contains(&html, "class=\"timeline\"", "/runs");
    assert_contains(&html, "class=\"step step-submitted\"", "/runs");
    assert_contains(&html, "class=\"step step-pending\"", "/runs");
    assert_contains(&html, CAMPAIGN_DRAFT_TITLE, "/runs");
}

// (7) Approval rail: the pending challenge is listed with its operation, and
// nothing secret from a challenge record is ever printed.
#[test]
fn approval_rail_lists_pending_challenge_and_never_leaks_grant_material() {
    let (fixture, ids) = populated("approval-rail");
    let viewer = Viewer::start(fixture.paths.clone());
    for path in ["/", "/dashboard", "/claims", "/graph", "/runs"] {
        let html = viewer.get(path).text();
        assert_contains(&html, &ids.pending_challenge, path);
        assert_contains(&html, DRAFT_ID, path);
        assert_contains(&html, "approve", path);
        assert_contains(
            &html,
            &format!("zbrain approval grant {}", ids.pending_challenge),
            path,
        );
        for (label, secret) in [
            ("granted challenge id", ids.granted_challenge.as_str()),
            ("token hash", ids.granted_token_sha256.as_str()),
            ("grant signature", ids.granted_sig.as_str()),
            ("grant key id", ids.granted_key_id.as_str()),
            ("action digest", ids.pending_action_digest.as_str()),
        ] {
            assert!(
                !html.contains(secret),
                "{path} printed the challenge {label} ({secret}):\n{}",
                snippet(&html)
            );
        }
    }
}

// (8) Empty workspace: every page still answers 200 and shows an empty state
// instead of failing or inventing content.
#[test]
fn empty_workspace_renders_empty_state_on_every_page() {
    let fixture = Fixture::new("empty");
    let viewer = Viewer::start(fixture.paths.clone());
    for (path, heading, current) in PAGES {
        let response = viewer.get(path);
        assert_eq!(response.status, 200, "{path} on an empty workspace");
        assert_page_headers(path, &response);
        let html = response.text();
        assert_contains(&html, &format!("<h1>{heading}</h1>"), path);
        assert_current_nav(path, &html, current);
        assert_contains(&html, "class=\"empty\"", path);
    }
}

// (9a) Methods: the viewer stays read-only; a mutating verb on a page route is
// a 405 with the same security headers and no body.
#[test]
fn mutating_methods_on_page_routes_are_405() {
    let (fixture, _ids) = populated("methods");
    let viewer = Viewer::start(fixture.paths.clone());
    let host = viewer.host();
    for method in ["POST", "PUT", "DELETE", "PATCH"] {
        for path in ["/", "/dashboard", "/claims", "/graph", "/runs"] {
            let response = viewer.ask(method, path, Some(&host));
            assert_eq!(response.status, 405, "{method} {path}");
            assert_eq!(
                response.header("content-security-policy"),
                Some(SECURITY_POLICY),
                "{method} {path} CSP"
            );
            assert_eq!(
                response.header("x-content-type-options"),
                Some("nosniff"),
                "{method} {path} nosniff"
            );
            assert!(
                response.body.is_empty(),
                "{method} {path} answered with a body"
            );
        }
    }
}

// (9b) HEAD: headers of the GET, no body, for the new page route.
#[test]
fn head_on_graph_returns_the_get_headers_without_a_body() {
    let (fixture, _ids) = populated("head");
    let viewer = Viewer::start(fixture.paths.clone());
    let host = viewer.host();
    let response = viewer.ask("HEAD", "/graph", Some(&host));
    assert_eq!(response.status, 200, "HEAD /graph");
    assert_page_headers("/graph", &response);
    assert!(response.body.is_empty(), "HEAD /graph carried a body");
    let get = viewer.get("/graph");
    assert_eq!(
        response.header("content-length"),
        get.header("content-length"),
        "HEAD advertises the length of the GET body"
    );
}

// (9c) Host: a rebinding page cannot read the viewer through any page route.
#[test]
fn foreign_host_is_rejected_on_page_routes() {
    let (fixture, _ids) = populated("host");
    let viewer = Viewer::start(fixture.paths.clone());
    let port = viewer.port;
    let wrong_port = if port == 65535 { port - 1 } else { port + 1 };
    for path in ["/", "/dashboard", "/claims", "/graph", "/runs"] {
        for host in [
            "evil.test".to_string(),
            format!("evil.test:{port}"),
            format!("127.0.0.1:{wrong_port}"),
            "127.0.0.1".to_string(),
        ] {
            let response = viewer.ask("GET", path, Some(&host));
            assert_eq!(response.status, 421, "{path} with Host {host}");
            assert_eq!(
                response.header("x-content-type-options"),
                Some("nosniff"),
                "{path} with Host {host}"
            );
            assert!(
                !response.text().contains("zbrain"),
                "{path} with Host {host} leaked a body"
            );
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct FileState {
    path: String,
    len: u64,
    mtime_nanos: u128,
    sha256: String,
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<FileState>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_dir() {
            collect_files(root, &path, out);
            continue;
        }
        let bytes = std::fs::read(&path).unwrap_or_default();
        let sha256 = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let mtime_nanos = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|delta| delta.as_nanos())
            .unwrap_or(0);
        out.push(FileState {
            path: path
                .strip_prefix(root)
                .unwrap_or(&path)
                .display()
                .to_string(),
            len: metadata.len(),
            mtime_nanos,
            sha256,
        });
    }
}

fn snapshot(root: &Path) -> Vec<FileState> {
    let mut files = Vec::new();
    collect_files(root, root, &mut files);
    files.sort_by(|left, right| left.path.cmp(&right.path));
    files
}

// (10) Read-only: rendering every page, including the error paths, changes no
// file under ZBRAIN_HOME (path, size, mtime, content). Page status is test
// (1)'s subject; here every answered page counts, and a 404 is the route
// before the page lands.
#[test]
fn fetching_every_page_writes_nothing_under_zbrain_home() {
    let (fixture, ids) = populated("read-only");
    let paths = fixture.paths.clone();
    let viewer = Viewer::start(paths.clone());
    let before = snapshot(&paths.runtime_dir);
    assert!(!before.is_empty(), "runtime snapshot is empty");

    let host = viewer.host();
    for (path, _heading, _current) in PAGES {
        let status = viewer.get(path).status;
        assert!(status == 200 || status == 404, "{path} answered {status}");
    }
    let evidence_status = viewer.get(&format!("/evidence/{}", ids.evidence)).status;
    assert!(
        evidence_status == 200 || evidence_status == 404,
        "referenced evidence page answered {evidence_status}"
    );
    assert_eq!(
        viewer
            .get(&format!("/evidence/{}", ids.unreferenced_evidence))
            .status,
        404
    );
    assert_eq!(viewer.get("/no-such-page").status, 404);
    let _ = viewer.ask("HEAD", "/graph", Some(&host));
    assert_eq!(viewer.ask("POST", "/dashboard", Some(&host)).status, 405);
    assert_eq!(viewer.ask("GET", "/", Some("evil.test")).status, 421);
    let _ = viewer.get(&format!("/api/claim/{}", ids.pending_challenge));

    let after = snapshot(&paths.runtime_dir);
    if before != after {
        let before_paths: BTreeSet<&str> = before.iter().map(|file| file.path.as_str()).collect();
        let after_paths: BTreeSet<&str> = after.iter().map(|file| file.path.as_str()).collect();
        let created: Vec<&&str> = after_paths.difference(&before_paths).collect();
        let removed: Vec<&&str> = before_paths.difference(&after_paths).collect();
        let changed: Vec<&FileState> = before
            .iter()
            .zip(after.iter())
            .filter(|(left, right)| left != right)
            .map(|(_, right)| right)
            .collect();
        panic!(
            "serving the viewer mutated ZBRAIN_HOME: created={created:?} removed={removed:?} changed={changed:?}"
        );
    }
}

// (11) Escaping: a hostile approved title renders as text on Knowledge and
// never as markup anywhere.
#[test]
fn hostile_claim_title_is_escaped_on_knowledge_and_graph() {
    let (fixture, _ids) = populated("escape");
    let viewer = Viewer::start(fixture.paths.clone());
    let knowledge = viewer.get("/claims");
    assert_eq!(knowledge.status, 200);
    let knowledge_html = knowledge.text();
    assert_contains(
        &knowledge_html,
        "&lt;img src=x onerror=1&gt;",
        "/claims escaped title",
    );
    let graph_html = viewer.get("/graph").text();
    for (path, html) in [("/claims", &knowledge_html), ("/graph", &graph_html)] {
        assert!(
            !html.contains("<img"),
            "{path} rendered the hostile title as markup:\n{}",
            snippet(html)
        );
        assert!(
            !html.contains(HOSTILE_TITLE),
            "{path} still carries the raw hostile title:\n{}",
            snippet(html)
        );
    }
}
