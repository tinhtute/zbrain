//! view.rs — the loopback read-only viewer served by `zbrain view`.
//!
//! std-only HTTP/1.1 over [`std::net::TcpListener`] (one thread per
//! connection): 127.0.0.1 bind with an ephemeral port, GET/HEAD only, strict
//! CSP + nosniff on every response, no CORS headers, 405 for anything else.
//! Page rendering mirrors assets/view/index.html with strict HTML text
//! escaping; the /api endpoints serve JSON (see [`ApiClaim`]).

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use include_dir::{include_dir, Dir};
use serde::Serialize;

use crate::claims::ClaimStore;
use crate::evidence::EvidenceStore;
use crate::paths::Paths;
use crate::workspace::resolve_current_workspace;

pub static VIEW_ASSETS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../../assets/view");

pub const SECURITY_POLICY: &str = "default-src 'self'; script-src 'none'; object-src 'none'";

pub struct Server {
    paths: Paths,
    listener: Option<TcpListener>,
    port: u16,
    url: String,
    stop: Arc<AtomicBool>,
}

impl Server {
    pub fn new(paths: Paths) -> Self {
        Self {
            paths,
            listener: None,
            port: 0,
            url: String::new(),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Binds loopback on an ephemeral port and records the bound address.
    /// Must be called before [`Server::serve`]. Returns the viewer URL.
    pub fn listen(&mut self) -> std::io::Result<String> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr: SocketAddr = listener.local_addr()?;
        self.port = addr.port();
        self.url = format!("http://127.0.0.1:{}", self.port);
        self.listener = Some(listener);
        Ok(self.url.clone())
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn stop_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// Serves the embedded viewer on the bound listener until
    /// [`Server::close`] is called. Blocks the calling thread.
    pub fn serve(&self) -> std::io::Result<()> {
        let listener = self
            .listener
            .as_ref()
            .ok_or_else(|| std::io::Error::other("view: Serve called before Listen"))?;
        listener.set_nonblocking(true)?;
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return Ok(());
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    let paths = self.paths.clone();
                    let port = self.port;
                    std::thread::spawn(move || {
                        let _ = handle_connection(stream, &paths, port);
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// Stops the server; the [`Server::serve`] loop exits promptly.
    pub fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn handle_connection(mut stream: TcpStream, paths: &Paths, port: u16) -> std::io::Result<()> {
    // Accepted streams inherit the listener's non-blocking mode; the handler
    // below is written as blocking I/O, so restore blocking mode first.
    // Without this, a read racing the client's write returns WouldBlock and
    // drops the connection unread — a load-dependent flake.
    stream.set_nonblocking(false)?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 65536 {
            break;
        }
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let response = route_request(&buf, paths, port);
    stream.write_all(&response)?;
    stream.flush()?;
    Ok(())
}

/// Accepts only `127.0.0.1:<port>` or `localhost:<port>` (host part
/// case-insensitive) so a DNS-rebound page cannot read from the viewer.
fn host_allowed(value: &str, port: u16) -> bool {
    let Some((host, host_port)) = value.trim().rsplit_once(':') else {
        return false;
    };
    (host.eq_ignore_ascii_case("127.0.0.1") || host.eq_ignore_ascii_case("localhost"))
        && host_port == port.to_string()
}

fn route_request(raw: &[u8], paths: &Paths, port: u16) -> Vec<u8> {
    let text = String::from_utf8_lossy(raw);
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let hosts: Vec<&str> = lines
        .by_ref()
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.trim().eq_ignore_ascii_case("host"))
        .map(|(_, value)| value)
        .collect();
    match hosts.as_slice() {
        [] => return http_response(400, "Bad Request", "text/plain; charset=utf-8", b"", "GET"),
        [one] if host_allowed(one, port) => {}
        _ => {
            return http_response(
                421,
                "Misdirected Request",
                "text/plain; charset=utf-8",
                b"",
                "GET",
            )
        }
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    if method != "GET" && method != "HEAD" {
        return http_response(
            405,
            "Method Not Allowed",
            "text/plain; charset=utf-8",
            b"",
            method,
        );
    }
    let head_only = method == "HEAD";
    let path = target.split('?').next().unwrap_or("/");
    let path = percent_decode(path);
    match path.as_str() {
        "/" => {
            let body = render_page(paths).unwrap_or_else(|_| b"viewer: page unavailable".to_vec());
            http_response(
                200,
                "OK",
                "text/html; charset=utf-8",
                &body,
                head_flag(head_only),
            )
        }
        "/style.css" => {
            static_response("style.css", "text/css; charset=utf-8", head_flag(head_only))
        }
        "/app.js" => static_response(
            "app.js",
            "text/javascript; charset=utf-8",
            head_flag(head_only),
        ),
        "/api/workspace" => {
            let (status, body) = match resolve_current_workspace(paths) {
                Err(err) => (500, json_error(&err.to_string())),
                Ok(current) => (
                    200,
                    api_json(&serde_json::json!({ "workspace": current.workspace })),
                ),
            };
            let reason = if status == 200 {
                "OK"
            } else {
                "Internal Server Error"
            };
            http_response(
                status,
                reason,
                "application/json; charset=utf-8",
                &body,
                head_flag(head_only),
            )
        }
        "/api/claims" => {
            let (status, body) = match approved_claims_json(paths) {
                Err(err) => (500, json_error(&err.to_string())),
                Ok(body) => (200, body),
            };
            let reason = if status == 200 {
                "OK"
            } else {
                "Internal Server Error"
            };
            http_response(
                status,
                reason,
                "application/json; charset=utf-8",
                &body,
                head_flag(head_only),
            )
        }
        _ => {
            if let Some(id) = path.strip_prefix("/api/claim/") {
                if id.is_empty() || id.contains('/') {
                    return http_response(
                        404,
                        "Not Found",
                        "application/json; charset=utf-8",
                        &json_error("claim not found"),
                        head_flag(head_only),
                    );
                }
                let (status, body) = match claim_json(paths, id) {
                    Err(ClaimApiError::NotFound) => (404, json_error("claim not found")),
                    Err(ClaimApiError::Server(message)) => (500, json_error(&message)),
                    Ok(body) => (200, body),
                };
                let reason = if status == 200 {
                    "OK"
                } else {
                    status_reason(status)
                };
                return http_response(
                    status,
                    reason,
                    "application/json; charset=utf-8",
                    &body,
                    head_flag(head_only),
                );
            }
            if let Some(id) = path.strip_prefix("/api/evidence/") {
                if id.is_empty() || id.contains('/') {
                    return http_response(
                        404,
                        "Not Found",
                        "application/json; charset=utf-8",
                        &json_error("evidence not found"),
                        head_flag(head_only),
                    );
                }
                let (status, body) = match evidence_json(paths, id) {
                    Err(ClaimApiError::NotFound) => (404, json_error("evidence not found")),
                    Err(ClaimApiError::Server(message)) => (500, json_error(&message)),
                    Ok(body) => (200, body),
                };
                let reason = if status == 200 {
                    "OK"
                } else {
                    status_reason(status)
                };
                return http_response(
                    status,
                    reason,
                    "application/json; charset=utf-8",
                    &body,
                    head_flag(head_only),
                );
            }
            http_response(
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                b"404 page not found\n",
                head_flag(head_only),
            )
        }
    }
}

fn head_flag(head_only: bool) -> &'static str {
    if head_only {
        "HEAD"
    } else {
        "GET"
    }
}

fn status_reason(status: u16) -> &'static str {
    match status {
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

fn http_response(
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    method: &str,
) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Security-Policy: {SECURITY_POLICY}\r\nContent-Type: {content_type}\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    if method != "HEAD" {
        out.extend_from_slice(body);
    }
    out
}

fn json_error(message: &str) -> Vec<u8> {
    api_json(&serde_json::json!({ "error": message }))
}

fn static_response(name: &str, content_type: &str, method: &str) -> Vec<u8> {
    match VIEW_ASSETS.get_file(name) {
        None => http_response(
            404,
            "Not Found",
            "text/plain; charset=utf-8",
            b"404 page not found\n",
            method,
        ),
        Some(file) => http_response(200, "OK", content_type, file.contents(), method),
    }
}

enum ClaimApiError {
    NotFound,
    Server(String),
}

/// HTML text escaping: & < > " ' only.
pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

struct ClaimView {
    id: String,
    tier: String,
    status: String,
    title: String,
    body: String,
    evidence: Vec<EvidenceView>,
}

struct EvidenceView {
    id: String,
    origin: String,
    media_type: String,
    content: String,
}

fn collect_views(paths: &Paths) -> Result<(String, Vec<ClaimView>), String> {
    let current = resolve_current_workspace(paths).map_err(|err| err.to_string())?;
    let scan = ClaimStore::new(paths.clone())
        .scan_workspace_trusted(&current.workspace)
        .map_err(|err| err.to_string())?;
    let evidence_store = EvidenceStore::new(paths.clone());
    let mut views = Vec::new();
    for claim in &scan.claims {
        if claim.status != crate::claims::CLAIM_STATUS_APPROVED {
            continue;
        }
        let mut view = ClaimView {
            id: claim.id.clone(),
            tier: claim.tier.clone(),
            status: claim.status.clone(),
            title: claim.title.clone(),
            body: claim.body.clone(),
            evidence: Vec::new(),
        };
        for id in &claim.evidence_ids {
            let Ok(evidence) = evidence_store.read(&current.workspace, id) else {
                continue;
            };
            let Ok(raw) = evidence_store.read_raw(&current.workspace, id) else {
                continue;
            };
            view.evidence.push(EvidenceView {
                id: evidence.id,
                origin: evidence.origin,
                media_type: evidence.media_type,
                content: String::from_utf8_lossy(&raw).into_owned(),
            });
        }
        views.push(view);
    }
    Ok((current.workspace, views))
}

/// Server-rendered viewer page. Literal structure mirrors
/// assets/view/index.html; every user-controlled value is HTML-escaped.
pub fn render_page(paths: &Paths) -> Result<Vec<u8>, String> {
    let (workspace, claims) = collect_views(paths).unwrap_or_default();
    Ok(render_views(&workspace, &claims).into_bytes())
}

fn render_views(workspace: &str, claims: &[ClaimView]) -> String {
    let mut out = String::new();
    out.push_str(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"UTF-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n<title>zbrain viewer</title>\n<link rel=\"stylesheet\" href=\"/style.css\">\n</head>\n<body>\n<div class=\"shell\">\n<nav class=\"sidebar\" aria-label=\"Claims\">\n<a class=\"brand\" href=\"#app\"><span class=\"brand-mark\" aria-hidden=\"true\"></span>zbrain</a>\n<div class=\"nav-groups\">\n",
    );
    for (tier, members) in group_by_tier(claims) {
        out.push_str("<div class=\"nav-group\">\n<p class=\"nav-group-label\">");
        out.push_str(&escape_html(tier));
        out.push_str("</p>\n<ul class=\"nav-list\">\n");
        for claim in members {
            out.push_str("<li><a class=\"nav-link\" href=\"#");
            out.push_str(&escape_html(&claim.id));
            out.push_str("\">");
            out.push_str(&escape_html(&claim.title));
            out.push_str("</a></li>\n");
        }
        out.push_str("</ul>\n</div>\n");
    }
    out.push_str(
        "</div>\n</nav>\n<main id=\"app\" class=\"content\">\n<header class=\"page-header\">\n<p class=\"eyebrow\">Agent workspace</p>\n<h1>zbrain</h1>\n<p class=\"status\">trusted memory viewer",
    );
    if !workspace.is_empty() {
        out.push_str(" · workspace: ");
        out.push_str(&escape_html(workspace));
    }
    out.push_str("</p>\n</header>\n<section id=\"claims\">\n<h2>Approved claims</h2>\n");
    if claims.is_empty() {
        out.push_str("\n<p class=\"status empty\">No approved claims.</p>\n");
    } else {
        out.push_str("\n<ul class=\"claims\">\n");
        for claim in claims {
            out.push_str("\n<li class=\"claim\" id=\"");
            out.push_str(&escape_html(&claim.id));
            out.push_str("\">\n<h3 class=\"claim-title\">");
            out.push_str(&escape_html(&claim.title));
            out.push_str("</h3>\n<p class=\"claim-meta\">");
            out.push_str(&escape_html(&claim.id));
            out.push_str(" · ");
            out.push_str(&escape_html(&claim.tier));
            out.push_str(" · <span class=\"claim-status\">");
            out.push_str(&escape_html(&claim.status));
            out.push_str("</span></p>\n<div class=\"claim-body\">");
            out.push_str(&escape_html(&claim.body));
            out.push_str("</div>\n");
            if !claim.evidence.is_empty() {
                out.push_str("\n<div class=\"evidence-list\">\n<h4>Evidence</h4>\n");
                for evidence in &claim.evidence {
                    out.push_str("\n<div class=\"evidence\">\n<p class=\"evidence-meta\">");
                    out.push_str(&escape_html(&evidence.id));
                    out.push_str(" · ");
                    out.push_str(&escape_html(&evidence.origin));
                    out.push_str(" · ");
                    out.push_str(&escape_html(&evidence.media_type));
                    out.push_str("</p>\n<pre class=\"evidence-content\">");
                    out.push_str(&escape_html(&evidence.content));
                    out.push_str("</pre>\n</div>\n");
                }
                out.push_str("\n</div>\n");
            }
            out.push_str("\n</li>\n");
        }
        out.push_str("\n</ul>\n");
    }
    out.push_str("\n</section>\n</main>\n</div>\n</body>\n</html>\n");
    out
}

/// Sidebar groups: claims by tier, tiers in first-seen order, claim order kept.
fn group_by_tier(claims: &[ClaimView]) -> Vec<(&str, Vec<&ClaimView>)> {
    let mut groups: Vec<(&str, Vec<&ClaimView>)> = Vec::new();
    for claim in claims {
        match groups.iter_mut().find(|(tier, _)| *tier == claim.tier) {
            Some((_, members)) => members.push(claim),
            None => groups.push((&claim.tier, vec![claim])),
        }
    }
    groups
}

fn approved_claims_json(paths: &Paths) -> Result<Vec<u8>, String> {
    let current = resolve_current_workspace(paths).map_err(|err| err.to_string())?;
    let scan = ClaimStore::new(paths.clone())
        .scan_workspace_trusted(&current.workspace)
        .map_err(|err| err.to_string())?;
    let claims: Vec<ApiClaim> = scan
        .claims
        .iter()
        .filter(|claim| claim.status == crate::claims::CLAIM_STATUS_APPROVED)
        .map(ApiClaim::from)
        .collect();
    Ok(api_json(&claims))
}

fn claim_json(paths: &Paths, id: &str) -> Result<Vec<u8>, ClaimApiError> {
    let current =
        resolve_current_workspace(paths).map_err(|err| ClaimApiError::Server(err.to_string()))?;
    let claim = ClaimStore::new(paths.clone())
        .read_trusted(&current.workspace, id)
        .map_err(|_| ClaimApiError::NotFound)?;
    Ok(api_json(&ApiClaim::from(&claim)))
}

fn evidence_json(paths: &Paths, id: &str) -> Result<Vec<u8>, ClaimApiError> {
    let current =
        resolve_current_workspace(paths).map_err(|err| ClaimApiError::Server(err.to_string()))?;
    let store = EvidenceStore::new(paths.clone());
    let evidence = store
        .read(&current.workspace, id)
        .map_err(|_| ClaimApiError::NotFound)?;
    let raw = store
        .read_raw(&current.workspace, id)
        .map_err(|err| ClaimApiError::Server(err.to_string()))?;
    Ok(api_json(&ApiEvidenceBody {
        evidence: ApiEvidence::from(&evidence),
        content: &String::from_utf8_lossy(&raw),
    }))
}

/// Serializes an /api body plus a trailing newline. `<`, `>`, `&` and
/// U+2028/2029 are escaped so a JSON body is never sniffed as markup; those
/// characters only occur inside JSON strings, so the pass is exact.
fn api_json<T: Serialize + ?Sized>(value: &T) -> Vec<u8> {
    let raw = serde_json::to_string(value).expect("viewer API types always serialize");
    let mut out = String::with_capacity(raw.len() + 1);
    for ch in raw.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    out.push('\n');
    out.into_bytes()
}

fn non_empty<T>(values: &[T]) -> Option<&[T]> {
    (!values.is_empty()).then_some(values)
}

/// /api claim shape: PascalCase keys (read by assets/view/app.js), empty
/// top-level lists as `null`, signature fields not exposed.
#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct ApiClaim<'a> {
    schema: &'a str,
    #[serde(rename = "Type")]
    claim_type: &'a str,
    #[serde(rename = "ID")]
    id: &'a str,
    tier: &'a str,
    path: &'a str,
    status: &'a str,
    title: &'a str,
    description: &'a str,
    resource: &'a str,
    basis: &'a str,
    created_at: &'a str,
    created_by: &'a str,
    verified_at: &'a str,
    verified_by: &'a str,
    verified_digest: &'a str,
    stale_after: &'a str,
    sources: Option<Vec<ApiSource<'a>>>,
    #[serde(rename = "EvidenceIDs")]
    evidence_ids: Option<&'a [String]>,
    #[serde(rename = "SupportingClaimIDs")]
    supporting_claim_ids: Option<&'a [String]>,
    supersedes: Option<&'a [String]>,
    conflicts_with: Option<&'a [String]>,
    contradicts: Option<Vec<ApiContradiction<'a>>>,
    tags: Option<&'a [String]>,
    transitions: Option<Vec<ApiTransition<'a>>>,
    body: &'a str,
}

#[derive(Serialize)]
struct ApiSource<'a> {
    id: &'a str,
    resource: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    title: &'a str,
    digest: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    spans: Vec<ApiSpan<'a>>,
}

#[derive(Serialize)]
struct ApiSpan<'a> {
    evidence_id: &'a str,
    start_line: i64,
    end_line: i64,
    digest: &'a str,
}

#[derive(Serialize)]
struct ApiContradiction<'a> {
    claim_id: &'a str,
    heuristic: &'a str,
}

#[derive(Serialize)]
struct ApiTransition<'a> {
    kind: &'a str,
    at: &'a str,
    by: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    reason: &'a str,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    related_claim_ids: &'a [String],
    #[serde(skip_serializing_if = "str::is_empty")]
    prior_verification_digest: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    authorization: Option<ApiAuthorization<'a>>,
}

#[derive(Serialize)]
struct ApiAuthorization<'a> {
    #[serde(skip_serializing_if = "str::is_empty")]
    challenge_id: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    method: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    mcp_client: &'a str,
}

impl<'a> From<&'a crate::claims::Claim> for ApiClaim<'a> {
    fn from(claim: &'a crate::claims::Claim) -> Self {
        let sources = claim.sources.iter().map(|source| ApiSource {
            id: &source.id,
            resource: &source.resource,
            title: &source.title,
            digest: &source.digest,
            spans: source
                .spans
                .iter()
                .map(|span| ApiSpan {
                    evidence_id: &span.evidence_id,
                    start_line: span.start_line,
                    end_line: span.end_line,
                    digest: &span.digest,
                })
                .collect(),
        });
        let contradicts = claim.contradicts.iter().map(|value| ApiContradiction {
            claim_id: &value.claim_id,
            heuristic: &value.heuristic,
        });
        let transitions = claim.transitions.iter().map(|value| ApiTransition {
            kind: &value.kind,
            at: &value.at,
            by: &value.by,
            reason: &value.reason,
            related_claim_ids: &value.related_claim_ids,
            prior_verification_digest: &value.prior_verification_digest,
            authorization: value.authorization.as_ref().map(|auth| ApiAuthorization {
                challenge_id: &auth.challenge_id,
                method: &auth.method,
                mcp_client: &auth.mcp_client,
            }),
        });
        Self {
            schema: &claim.schema,
            claim_type: &claim.claim_type,
            id: &claim.id,
            tier: &claim.tier,
            path: &claim.path,
            status: &claim.status,
            title: &claim.title,
            description: &claim.description,
            resource: &claim.resource,
            basis: &claim.basis,
            created_at: &claim.created_at,
            created_by: &claim.created_by,
            verified_at: &claim.verified_at,
            verified_by: &claim.verified_by,
            verified_digest: &claim.verified_digest,
            stale_after: &claim.stale_after,
            sources: non_empty(&claim.sources).map(|_| sources.collect()),
            evidence_ids: non_empty(&claim.evidence_ids),
            supporting_claim_ids: non_empty(&claim.supporting_claim_ids),
            supersedes: non_empty(&claim.supersedes),
            conflicts_with: non_empty(&claim.conflicts_with),
            contradicts: non_empty(&claim.contradicts).map(|_| contradicts.collect()),
            tags: non_empty(&claim.tags),
            transitions: non_empty(&claim.transitions).map(|_| transitions.collect()),
            body: &claim.body,
        }
    }
}

/// /api/evidence metadata shape, including `deduped`.
#[derive(Serialize)]
struct ApiEvidence<'a> {
    id: &'a str,
    origin: &'a str,
    captured_at: &'a str,
    media_type: &'a str,
    byte_length: i64,
    sha256: &'a str,
    deduped: bool,
}

impl<'a> From<&'a crate::evidence::Evidence> for ApiEvidence<'a> {
    fn from(evidence: &'a crate::evidence::Evidence) -> Self {
        Self {
            id: &evidence.id,
            origin: &evidence.origin,
            captured_at: &evidence.captured_at,
            media_type: &evidence.media_type,
            byte_length: evidence.byte_length,
            sha256: &evidence.sha256,
            deduped: evidence.deduped,
        }
    }
}

#[derive(Serialize)]
struct ApiEvidenceBody<'a> {
    evidence: ApiEvidence<'a>,
    content: &'a str,
}

fn percent_decode(input: &str) -> String {
    let mut out = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && bytes[index + 1].is_ascii_hexdigit()
            && bytes[index + 2].is_ascii_hexdigit()
        {
            let hex = &input[index + 1..index + 3];
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[allow(dead_code)]
fn view_asset_names() -> Vec<&'static str> {
    let mut names = Vec::new();
    for entry in VIEW_ASSETS.entries() {
        use include_dir::DirEntry;
        if let DirEntry::File(file) = entry {
            if let Some(name) = file.path().to_str() {
                names.push(name);
            }
        }
    }
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claims::{
        Claim, CLAIM_BASIS_EVIDENCE, CLAIM_BASIS_OWNER, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE,
    };
    use crate::clock::FixedClock;
    use crate::config::ensure_config;
    use crate::evidence::EvidenceStore;
    use crate::paths::Options;
    use chrono::{TimeZone, Utc};
    use std::net::TcpStream;
    use std::time::Duration;

    struct HttpResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl HttpResponse {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }
    }

    fn request(port: u16, method: &str, path: &str) -> HttpResponse {
        request_with_host(port, method, path, Some(&format!("127.0.0.1:{port}")))
    }

    fn request_with_host(port: u16, method: &str, path: &str, host: Option<&str>) -> HttpResponse {
        // Readiness probe: the serve thread may not have reached accept()
        // yet under parallel-test load. Bound sockets queue the handshake,
        // but retrying connect removes all startup timing from the test.
        let mut stream = None;
        for _ in 0..200 {
            match TcpStream::connect(("127.0.0.1", port)) {
                Ok(connected) => {
                    stream = Some(connected);
                    break;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        let mut stream = stream.expect("viewer test server did not become ready");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let host_line = host.map(|h| format!("Host: {h}\r\n")).unwrap_or_default();
        let text = format!("{method} {path} HTTP/1.1\r\n{host_line}Connection: close\r\n\r\n");
        stream.write_all(text.as_bytes()).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|pos| pos + 4)
            .unwrap_or(raw.len());
        let head = String::from_utf8_lossy(&raw[..split]).into_owned();
        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("0")
            .parse()
            .unwrap_or(0);
        let mut headers = Vec::new();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            if let Some((key, value)) = line.split_once(':') {
                headers.push((key.trim().to_string(), value.trim().to_string()));
            }
        }
        HttpResponse {
            status,
            headers,
            body: raw[split..].to_vec(),
        }
    }

    fn test_paths(name: &str) -> (std::path::PathBuf, Paths) {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "zbrain-view-{}-{}-{name}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut paths = Paths::resolve(Options {
            cwd: Some(dir.clone()),
            home_dir: Some(dir.clone()),
            runtime_dir: Some(dir.join(".zbrain")),
        })
        .unwrap();
        paths.key_dir = crate::signing::test_key_dir();
        ensure_config(&paths.config_file).unwrap();
        (dir, paths)
    }

    // A simpler harness: drive routing + rendering without sockets for unit
    // coverage, and use one socket smoke test for the accept loop.
    #[test]
    fn loopback_binds_ephemeral_port() {
        let (_dir, paths) = test_paths("bind");
        let mut server = Server::new(paths);
        let url = server.listen().unwrap();
        assert!(url.starts_with("http://127.0.0.1:"));
        assert!(server.port() > 0);
    }

    #[test]
    fn root_serves_page_with_strict_headers() {
        let (_dir, paths) = test_paths("root");
        let body = render_page(&paths).unwrap();
        let text = String::from_utf8(body).unwrap();
        assert!(text.contains("zbrain"));
        let response = route_request(
            b"GET / HTTP/1.1\r\nHost: 127.0.0.1:4000\r\n\r\n",
            &paths,
            4000,
        );
        let text = String::from_utf8(response).unwrap();
        assert!(text.starts_with("HTTP/1.1 200 OK"));
        assert!(text.contains(
            "Content-Security-Policy: default-src 'self'; script-src 'none'; object-src 'none'"
        ));
        assert!(text.contains("X-Content-Type-Options: nosniff"));
        assert!(!text.to_lowercase().contains("access-control-"));
    }

    #[test]
    fn rejects_mutation_methods() {
        let (_dir, paths) = test_paths("methods");
        for method in [
            "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "TRACE", "CONNECT", "BREW",
        ] {
            let raw = format!("{method} / HTTP/1.1\r\nHost: localhost:4000\r\n\r\n");
            let response = route_request(raw.as_bytes(), &paths, 4000);
            let text = String::from_utf8(response).unwrap();
            assert!(text.starts_with("HTTP/1.1 405"), "{method}: {text}");
            assert!(text.contains("Content-Security-Policy:"), "{method}");
        }
    }

    #[test]
    fn unknown_paths_are_404() {
        let (_dir, paths) = test_paths("404");
        for path in ["/missing.html", "/index.html", "/embed.go"] {
            let raw = format!("GET {path} HTTP/1.1\r\nHost: localhost:4000\r\n\r\n");
            let response = route_request(raw.as_bytes(), &paths, 4000);
            assert!(
                String::from_utf8(response)
                    .unwrap()
                    .starts_with("HTTP/1.1 404"),
                "{path}"
            );
        }
    }

    #[test]
    fn static_assets_served() {
        let (_dir, paths) = test_paths("static");
        for (path, content_type) in [
            ("/style.css", "text/css; charset=utf-8"),
            ("/app.js", "text/javascript; charset=utf-8"),
        ] {
            let raw = format!("GET {path} HTTP/1.1\r\nHost: localhost:4000\r\n\r\n");
            let response = route_request(raw.as_bytes(), &paths, 4000);
            let text = String::from_utf8(response).unwrap();
            assert!(text.starts_with("HTTP/1.1 200"), "{path}: {text}");
            assert!(
                text.contains(&format!("Content-Type: {content_type}")),
                "{path}"
            );
        }
    }

    #[test]
    fn page_escapes_claim_and_evidence() {
        let (_dir, paths) = test_paths("escape");
        let now = FixedClock::new(Utc.with_ymd_and_hms(2026, 7, 30, 9, 0, 0).unwrap());
        crate::workspace::create_workspace(&paths, "research", &now).unwrap();
        let source = _dir.join("source.html");
        let raw_html = "<h1>Evidence header</h1>\n<p>raw <b>bold</b> text</p>";
        std::fs::write(&source, raw_html).unwrap();
        let evidence = EvidenceStore::new(paths.clone())
            .add_file("research", &source, "file://source.html", "text/html", &now)
            .unwrap();
        let store = ClaimStore::with_clock(paths.clone(), std::sync::Arc::new(now));
        store
            .write_draft(
                "research",
                Claim {
                    claim_type: OKF_CLAIM_TYPE.to_string(),
                    id: "clm_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
                    tier: "projects".to_string(),
                    status: CLAIM_STATUS_DRAFT.to_string(),
                    title: "Escaping claim".to_string(),
                    basis: CLAIM_BASIS_EVIDENCE.to_string(),
                    created_at: "2026-07-30T09:00:00Z".to_string(),
                    created_by: "owner".to_string(),
                    evidence_ids: vec![evidence.id],
                    body: "Safe text <script>alert('xss')</script>\n<img src=x onerror=alert(1)>"
                        .to_string(),
                    ..Claim::default()
                },
            )
            .unwrap();
        store
            .approve("research", "clm_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
            .unwrap();

        let page = String::from_utf8(render_page(&paths).unwrap()).unwrap();
        assert!(
            page.contains("Safe text &lt;script&gt;alert(&#39;xss&#39;)&lt;/script&gt;"),
            "{page}"
        );
        assert!(!page.contains("<script>alert('xss')</script>"));
        assert!(
            page.contains("&lt;h1&gt;Evidence header&lt;/h1&gt;"),
            "{page}"
        );
        assert!(!page.contains("<h1>Evidence header</h1>"));
        assert!(page.contains("<nav class=\"sidebar\""), "{page}");
        assert!(
            page.contains("<p class=\"nav-group-label\">projects</p>"),
            "{page}"
        );
        assert!(
            page.contains(
                "<a class=\"nav-link\" href=\"#clm_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\">Escaping claim</a>"
            ),
            "{page}"
        );
    }

    fn view(id: &str, tier: &str, title: &str) -> ClaimView {
        ClaimView {
            id: id.to_string(),
            tier: tier.to_string(),
            status: "approved".to_string(),
            title: title.to_string(),
            body: String::new(),
            evidence: Vec::new(),
        }
    }

    #[test]
    fn sidebar_escapes_and_groups_by_tier() {
        let claims = [
            view("c1", "pro\"j<ect>&", "Ti\"tle<&'"),
            view("c\"2><x", "decisions", "second"),
            view("c3", "pro\"j<ect>&", "third"),
        ];
        let page = render_views("ws", &claims);
        assert!(
            page.contains("<p class=\"nav-group-label\">pro&#34;j&lt;ect&gt;&amp;</p>"),
            "{page}"
        );
        assert!(
            page.contains("<a class=\"nav-link\" href=\"#c1\">Ti&#34;tle&lt;&amp;&#39;</a>"),
            "{page}"
        );
        assert!(
            page.contains("href=\"#c&#34;2&gt;&lt;x\">second</a>"),
            "{page}"
        );
        assert!(!page.contains("<ect>") && !page.contains("<x"), "{page}");
        // Tiers in first-seen order; the first tier keeps c1 then c3.
        let first = page.find("pro&#34;j").unwrap();
        let second = page.find(">decisions<").unwrap();
        assert!(first < second, "{page}");
        let c1 = page.find("href=\"#c1\"").unwrap();
        let c3 = page.find("href=\"#c3\"").unwrap();
        assert!(c1 < c3 && c3 < second, "{page}");
    }

    #[test]
    fn empty_page_says_so_once_outside_the_nav() {
        let page = render_views("ws", &[]);
        assert_eq!(page.matches("No approved claims.").count(), 1, "{page}");
        assert!(page.contains("<p class=\"status empty\">No approved claims.</p>"));
        assert!(!page.contains("class=\"nav-group\""), "{page}");
    }

    #[test]
    fn api_endpoints_return_json() {
        let (_dir, paths) = test_paths("api");
        let now = FixedClock::new(Utc.with_ymd_and_hms(2026, 7, 30, 9, 0, 0).unwrap());
        crate::workspace::create_workspace(&paths, "research", &now).unwrap();
        let store = ClaimStore::with_clock(paths.clone(), std::sync::Arc::new(now));
        store
            .write_draft(
                "research",
                Claim {
                    claim_type: OKF_CLAIM_TYPE.to_string(),
                    id: "clm_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
                    tier: "projects".to_string(),
                    status: CLAIM_STATUS_DRAFT.to_string(),
                    title: "API Claim".to_string(),
                    basis: CLAIM_BASIS_OWNER.to_string(),
                    created_at: "2026-07-30T09:00:00Z".to_string(),
                    created_by: "owner".to_string(),
                    body: "api body\n".to_string(),
                    ..Claim::default()
                },
            )
            .unwrap();
        store
            .approve("research", "clm_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
            .unwrap();

        for path in [
            "/api/workspace",
            "/api/claims",
            "/api/claim/clm_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        ] {
            let raw = format!("GET {path} HTTP/1.1\r\nHost: localhost:4000\r\n\r\n");
            let response = route_request(raw.as_bytes(), &paths, 4000);
            let text = String::from_utf8(response).unwrap();
            assert!(text.starts_with("HTTP/1.1 200"), "{path}: {text}");
            let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
            assert!(
                serde_json::from_str::<serde_json::Value>(body).is_ok(),
                "{path}: {body}"
            );
        }
        let raw = "GET /api/workspace HTTP/1.1\r\nHost: localhost:4000\r\n\r\n";
        let response = String::from_utf8(route_request(raw.as_bytes(), &paths, 4000)).unwrap();
        let body = response.split("\r\n\r\n").nth(1).unwrap_or("");
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(parsed["workspace"], "research");
    }

    #[test]
    fn head_returns_headers_without_body() {
        let (_dir, paths) = test_paths("head");
        let raw = "HEAD / HTTP/1.1\r\nHost: localhost:4000\r\n\r\n";
        let response = route_request(raw.as_bytes(), &paths, 4000);
        let text = String::from_utf8(response).unwrap();
        assert!(text.starts_with("HTTP/1.1 200"), "{text}");
        let body = text.split("\r\n\r\n").nth(1).unwrap_or("MISSING");
        assert_eq!(body, "");
    }

    #[test]
    fn socket_smoke_serves_until_close() {
        let (_dir, paths) = test_paths("socket");
        let mut server = Server::new(paths);
        let url = server.listen().unwrap();
        let port: u16 = url.rsplit(':').next().unwrap().parse().unwrap();
        // The test runner has no TTY; assert loopback explicitly.
        let socket: std::net::SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        assert!(socket.ip().is_loopback());
        let stop = server.stop_handle();
        let serving = std::thread::spawn(move || {
            let _ = server.serve();
        });
        let response = request(port, "GET", "/");
        assert_eq!(response.status, 200);
        assert_eq!(
            response.header("Content-Security-Policy"),
            Some("default-src 'self'; script-src 'none'; object-src 'none'")
        );
        assert_eq!(response.header("X-Content-Type-Options"), Some("nosniff"));
        assert!(response.header("Access-Control-Allow-Origin").is_none());
        assert!(String::from_utf8(response.body).unwrap().contains("zbrain"));
        let head = request(port, "HEAD", "/");
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());
        let post = request(port, "POST", "/");
        assert_eq!(post.status, 405);
        stop.store(true, Ordering::SeqCst);
        serving.join().unwrap();
    }

    #[test]
    fn host_header_must_be_loopback_with_bound_port() {
        let (_dir, paths) = test_paths("host");
        let now = FixedClock::new(Utc.with_ymd_and_hms(2026, 7, 30, 9, 0, 0).unwrap());
        crate::workspace::create_workspace(&paths, "research", &now).unwrap();
        let mut server = Server::new(paths);
        let url = server.listen().unwrap();
        let port: u16 = url.rsplit(':').next().unwrap().parse().unwrap();
        let other = if port == 65535 { port - 1 } else { port + 1 };
        let stop = server.stop_handle();
        let serving = std::thread::spawn(move || {
            let _ = server.serve();
        });
        for path in ["/", "/api/workspace", "/api/claims"] {
            for bad in [
                "attacker.example".to_string(),
                format!("attacker.example:{port}"),
                format!("127.0.0.1:{other}"),
                "127.0.0.1".to_string(),
                format!("[::1]:{port}"),
                format!("localhost.evil:{port}"),
            ] {
                let response = request_with_host(port, "GET", path, Some(&bad));
                assert_eq!(response.status, 421, "{path} Host: {bad}");
                assert_eq!(response.header("X-Content-Type-Options"), Some("nosniff"));
                assert!(response.header("Content-Security-Policy").is_some());
                assert!(response.header("Access-Control-Allow-Origin").is_none());
                let body = String::from_utf8(response.body).unwrap();
                assert!(!body.contains("zbrain"), "{path} leaked body: {body}");
            }
            let missing = request_with_host(port, "GET", path, None);
            assert_eq!(missing.status, 400, "{path} without Host");
        }
        for good in [
            format!("127.0.0.1:{port}"),
            format!("localhost:{port}"),
            format!("LOCALHOST:{port}"),
        ] {
            for path in ["/", "/api/workspace"] {
                let response = request_with_host(port, "GET", path, Some(&good));
                assert_eq!(response.status, 200, "{path} Host: {good}");
            }
        }
        stop.store(true, Ordering::SeqCst);
        serving.join().unwrap();
    }

    #[test]
    fn escape_html_escapes_special_chars() {
        assert_eq!(escape_html("&<>\"'"), "&amp;&lt;&gt;&#34;&#39;");
        assert_eq!(escape_html("plain · text"), "plain · text");
    }

    /// Pins the /api byte shape: PascalCase claim keys, `null` for empty
    /// top-level lists, omitted empty nested fields, markup-safe escaping.
    #[test]
    fn api_json_shapes_are_pinned() {
        let empty = crate::claims::Claim::default();
        let full = full_api_claim();
        for (claim, want) in [
            (
                &empty,
                r##"{"Schema":"","Type":"","ID":"","Tier":"","Path":"","Status":"","Title":"","Description":"","Resource":"","Basis":"","CreatedAt":"","CreatedBy":"","VerifiedAt":"","VerifiedBy":"","VerifiedDigest":"","StaleAfter":"","Sources":null,"EvidenceIDs":null,"SupportingClaimIDs":null,"Supersedes":null,"ConflictsWith":null,"Contradicts":null,"Tags":null,"Transitions":null,"Body":""}"##,
            ),
            (
                &full,
                r##"{"Schema":"s","Type":"zbrain.claim","ID":"clm_1","Tier":"fact","Path":"wiki/x.md","Status":"approved","Title":"T \u003ca\u003e \u0026 \"q\"","Description":"d\u2028e","Resource":"r","Basis":"evidence","CreatedAt":"c","CreatedBy":"cb","VerifiedAt":"va","VerifiedBy":"vb","VerifiedDigest":"vd","StaleAfter":"sa","Sources":[{"id":"src1","resource":"res","title":"st","digest":"dg","spans":[{"evidence_id":"evd_1","start_line":1,"end_line":2,"digest":"sd"},{"evidence_id":"evd_2","start_line":3,"end_line":4,"digest":"sd2"}]},{"id":"src2","resource":"res2","digest":"dg2"}],"EvidenceIDs":["evd_1","evd_2"],"SupportingClaimIDs":["clm_2"],"Supersedes":null,"ConflictsWith":["clm_3"],"Contradicts":[{"claim_id":"clm_4","heuristic":"h"}],"Tags":["t1"],"Transitions":[{"kind":"approve","at":"a","by":"b"},{"kind":"supersede","at":"a2","by":"b2","reason":"why","related_claim_ids":["clm_5"],"prior_verification_digest":"pvd","authorization":{"method":"tty","mcp_client":"cl"}},{"kind":"revoke","at":"a3","by":"b3","authorization":{}}],"Body":"line\n\t\u003cscript\u003e\u0026amp;\b\u0001\\"}"##,
            ),
        ] {
            let got = String::from_utf8(api_json(&ApiClaim::from(claim))).unwrap();
            assert_eq!(got, format!("{want}\n"));
            serde_json::from_str::<serde_json::Value>(&got).expect("valid JSON");
        }
        let evidence = crate::evidence::Evidence {
            id: "evd_1".into(),
            origin: "file:///a<b>&c".into(),
            captured_at: "2026-01-01T00:00:00Z".into(),
            media_type: "text/plain".into(),
            byte_length: 12,
            sha256: "ab".into(),
            deduped: true,
        };
        let got = String::from_utf8(api_json(&ApiEvidence::from(&evidence))).unwrap();
        assert_eq!(
            got,
            format!(
                "{}\n",
                r##"{"id":"evd_1","origin":"file:///a\u003cb\u003e\u0026c","captured_at":"2026-01-01T00:00:00Z","media_type":"text/plain","byte_length":12,"sha256":"ab","deduped":true}"##
            )
        );
        let body = ApiEvidenceBody {
            evidence: ApiEvidence::from(&evidence),
            content: "x<y>\n",
        };
        let got = String::from_utf8(api_json(&body)).unwrap();
        let want_content = r##""x\u003cy\u003e\n""##;
        assert_eq!(
            got,
            format!(
                "{{\"evidence\":{},\"content\":{want_content}}}\n",
                r##"{"id":"evd_1","origin":"file:///a\u003cb\u003e\u0026c","captured_at":"2026-01-01T00:00:00Z","media_type":"text/plain","byte_length":12,"sha256":"ab","deduped":true}"##
            )
        );
    }

    fn full_api_claim() -> crate::claims::Claim {
        use crate::claims::*;
        Claim {
            schema: "s".into(),
            claim_type: "zbrain.claim".into(),
            id: "clm_1".into(),
            tier: "fact".into(),
            path: "wiki/x.md".into(),
            status: "approved".into(),
            title: "T <a> & \"q\"".into(),
            description: "d\u{2028}e".into(),
            resource: "r".into(),
            basis: "evidence".into(),
            created_at: "c".into(),
            created_by: "cb".into(),
            verified_at: "va".into(),
            verified_by: "vb".into(),
            verified_digest: "vd".into(),
            verified_alg: "ed25519".into(),
            verified_key_id: "k".into(),
            verified_sig: "sig".into(),
            stale_after: "sa".into(),
            about: Vec::new(),
            sources: vec![
                ClaimSource {
                    id: "src1".into(),
                    resource: "res".into(),
                    title: "st".into(),
                    digest: "dg".into(),
                    spans: vec![
                        EvidenceSpan {
                            evidence_id: "evd_1".into(),
                            start_line: 1,
                            end_line: 2,
                            digest: "sd".into(),
                        },
                        EvidenceSpan {
                            evidence_id: "evd_2".into(),
                            start_line: 3,
                            end_line: 4,
                            digest: "sd2".into(),
                        },
                    ],
                },
                ClaimSource {
                    id: "src2".into(),
                    resource: "res2".into(),
                    title: String::new(),
                    digest: "dg2".into(),
                    spans: vec![],
                },
            ],
            evidence_ids: vec!["evd_1".into(), "evd_2".into()],
            supporting_claim_ids: vec!["clm_2".into()],
            supersedes: vec![],
            conflicts_with: vec!["clm_3".into()],
            contradicts: vec![Contradiction {
                claim_id: "clm_4".into(),
                heuristic: "h".into(),
            }],
            tags: vec!["t1".into()],
            transitions: vec![
                ClaimTransition {
                    kind: "approve".into(),
                    at: "a".into(),
                    by: "b".into(),
                    reason: String::new(),
                    related_claim_ids: vec![],
                    prior_verification_digest: String::new(),
                    authorization: None,
                },
                ClaimTransition {
                    kind: "supersede".into(),
                    at: "a2".into(),
                    by: "b2".into(),
                    reason: "why".into(),
                    related_claim_ids: vec!["clm_5".into()],
                    prior_verification_digest: "pvd".into(),
                    authorization: Some(ClaimTransitionAuthorization {
                        challenge_id: String::new(),
                        method: "tty".into(),
                        mcp_client: "cl".into(),
                    }),
                },
                ClaimTransition {
                    kind: "revoke".into(),
                    at: "a3".into(),
                    by: "b3".into(),
                    reason: String::new(),
                    related_claim_ids: vec![],
                    prior_verification_digest: String::new(),
                    authorization: Some(ClaimTransitionAuthorization::default()),
                },
            ],
            body: "line\n\t<script>&amp;\u{0008}\u{0001}\\".into(),
        }
    }
}
