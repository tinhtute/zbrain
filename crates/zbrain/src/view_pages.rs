//! view_pages.rs — server-rendered workspace pages for `zbrain view`.
//!
//! Read-only page rendering. Every reader here opens files with plain
//! `std::fs` after a `symlink_metadata` check, takes no workspace lock, and
//! writes nothing: rendering a page must never create, modify, or rebuild
//! anything. The shared shell (sidebar, page header, activity rail, approval
//! requests) wraps each page body.
//!
//! Trust rules (see AGENTS.md): only `ClaimStore::scan_workspace_trusted`
//! claims with `status == approved` are rendered as content. Evidence is
//! reachable only through a trusted claim's `evidence_ids`. Drafts, invalid
//! claims and unreferenced evidence are never shown; the invalid count is a
//! number only. Every user-controlled string goes through [`escape_html`].
//! Any read failure becomes an explicit `.gap` line naming what is
//! unavailable — never a fabricated value and never a 500 page.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::approval::Challenge;
use crate::campaign::{
    CampaignRun, CAMPAIGN_DRAFT_STATUS_PENDING, CAMPAIGN_DRAFT_STATUS_SUBMITTED,
    CAMPAIGN_DRAFT_STATUS_SUPERSEDED_BY_OWNER, CAMPAIGN_PHASE_FINISHED, CAMPAIGN_SCHEMA_VERSION,
};
use crate::claims::{is_evidence_id, ClaimStore, CLAIM_STATUS_APPROVED};
use crate::evidence::EvidenceStore;
use crate::paths::Paths;
use crate::view::escape_html;
use crate::workspace::resolve_current_workspace;

const HTML_CONTENT_TYPE: &str = "text/html; charset=utf-8";
const TEXT_CONTENT_TYPE: &str = "text/plain; charset=utf-8";
const CAMPAIGN_DIRECTORY: &str = "campaigns";
const CHALLENGE_DIRECTORY: &str = ".zbrain/challenges";
const ACTIVITY_LIMIT: usize = 8;
/// SHA-256 is printed with at most 16 hex characters (contract: never a full digest).
const DIGEST_PREVIEW: usize = 16;
const GRAPH_WIDTH: f64 = 720.0;
const GRAPH_HEIGHT: f64 = 420.0;
const GRAPH_CLAIM_RADIUS: f64 = 110.0;
const GRAPH_EVIDENCE_RADIUS: f64 = 180.0;

/// One HTTP answer for a page route; `view` owns the header and method rules.
pub(crate) struct RenderedPage {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

fn html(body: Vec<u8>) -> RenderedPage {
    RenderedPage {
        status: 200,
        content_type: HTML_CONTENT_TYPE,
        body,
    }
}

fn not_found() -> RenderedPage {
    RenderedPage {
        status: 404,
        content_type: TEXT_CONTENT_TYPE,
        body: b"404 page not found\n".to_vec(),
    }
}

/// Routes a viewer path to a page, or `None` when the path is not a page.
/// `/evidence/<id>` answers 404 both for an unknown and for an unreferenced
/// id: only evidence behind a trusted approved claim exists in the viewer.
pub(crate) fn route(paths: &Paths, path: &str) -> Option<RenderedPage> {
    match path {
        "/" | "/dashboard" => Some(html(dashboard(paths))),
        "/claims" => Some(html(knowledge(paths))),
        "/graph" => Some(html(graph(paths))),
        "/runs" => Some(html(runs(paths))),
        _ => {
            let id = path.strip_prefix("/evidence/")?;
            if id.is_empty() || id.contains('/') {
                return Some(not_found());
            }
            let data = collect(paths);
            match evidence_page(&data, id) {
                Some(body) => Some(html(body)),
                None => Some(not_found()),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Read-only data collection
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct TrustedClaim {
    id: String,
    title: String,
    tier: String,
    body: String,
    verified_at: String,
    evidence_ids: Vec<String>,
    supporting: Vec<String>,
    conflicts: Vec<String>,
}

#[derive(Debug)]
struct EvidenceItem {
    id: String,
    origin: String,
    media_type: String,
    captured_at: String,
    byte_length: i64,
    sha256: String,
    content: String,
}

#[derive(Debug)]
struct ActivityRow {
    kind: &'static str,
    id: String,
    at: String,
}

#[derive(Debug)]
struct ApprovalRow {
    id: String,
    operation: String,
    claim_id: String,
    expires_at: String,
}

#[derive(Debug)]
struct DraftRow {
    title: String,
    status: String,
    submitted_at: String,
}

#[derive(Debug)]
struct RunRow {
    run_id: String,
    phase: String,
    created_at: String,
    updated_at: String,
    drafts: Vec<DraftRow>,
}

/// Everything a page needs, or an explicit reason why a part is unavailable.
#[derive(Debug, Default)]
struct PageData {
    workspace: String,
    workspace_gap: Option<String>,
    claims: Vec<TrustedClaim>,
    rejected: u64,
    claims_gap: Option<String>,
    evidence: Vec<EvidenceItem>,
    evidence_gaps: Vec<(String, String)>,
    activity: Vec<ActivityRow>,
    activity_gap: Option<String>,
    approvals: Vec<ApprovalRow>,
    approvals_gap: Option<String>,
    approval_gaps: Vec<(String, String)>,
    runs: Vec<RunRow>,
    runs_gap: Option<String>,
    run_gaps: Vec<(String, String)>,
    gap_count: Option<u64>,
    gap_count_gap: Option<String>,
}

impl PageData {
    fn active_runs(&self) -> usize {
        self.runs
            .iter()
            .filter(|run| run.phase != CAMPAIGN_PHASE_FINISHED)
            .count()
    }

    /// Every run record was readable, so the run list (and its count) is
    /// complete. A single unreadable record makes the count unknown.
    fn runs_known(&self) -> bool {
        self.workspace_gap.is_none() && self.runs_gap.is_none() && self.run_gaps.is_empty()
    }

    /// Same rule for pending approval requests.
    fn approvals_known(&self) -> bool {
        self.workspace_gap.is_none()
            && self.approvals_gap.is_none()
            && self.approval_gaps.is_empty()
    }

    fn has_gap(&self) -> bool {
        self.workspace_gap.is_some()
            || self.claims_gap.is_some()
            || self.activity_gap.is_some()
            || self.approvals_gap.is_some()
            || self.runs_gap.is_some()
            || self.gap_count_gap.is_some()
            || !self.evidence_gaps.is_empty()
            || !self.approval_gaps.is_empty()
            || !self.run_gaps.is_empty()
    }
}

/// Collects every page input once. A failure in one source never hides the
/// others; it only replaces that source with a gap reason.
fn collect(paths: &Paths) -> PageData {
    let mut data = PageData::default();
    let current = match resolve_current_workspace(paths) {
        Ok(current) => current,
        Err(err) => {
            data.workspace_gap = Some(err.to_string());
            return data;
        }
    };
    data.workspace = current.workspace;
    let root = match crate::boundary::validate_workspace(paths, &data.workspace) {
        Ok(root) => root,
        Err(err) => {
            data.workspace_gap = Some(err.to_string());
            return data;
        }
    };
    collect_claims(paths, &mut data);
    data.gap_count = match crate::coordination::gap_ledger_count(paths, &data.workspace) {
        Ok(count) => Some(count),
        Err(err) => {
            data.gap_count_gap = Some(err.to_string());
            None
        }
    };
    collect_activity(&root, &mut data);
    collect_approvals(&root, &mut data);
    collect_runs(&root, &mut data);
    data
}

fn read_evidence(store: &EvidenceStore, workspace: &str, id: &str) -> Result<EvidenceItem, String> {
    if !is_evidence_id(id) {
        return Err("id is not an evidence id".to_string());
    }
    let evidence = store.read(workspace, id).map_err(|err| err.to_string())?;
    let raw = store
        .read_raw(workspace, id)
        .map_err(|err| err.to_string())?;
    Ok(EvidenceItem {
        id: evidence.id,
        origin: evidence.origin,
        media_type: evidence.media_type,
        captured_at: evidence.captured_at,
        byte_length: evidence.byte_length,
        sha256: evidence.sha256,
        content: String::from_utf8_lossy(&raw).into_owned(),
    })
}

fn collect_claims(paths: &Paths, data: &mut PageData) {
    let scan = match ClaimStore::new(paths.clone()).scan_workspace_trusted(&data.workspace) {
        Ok(scan) => scan,
        Err(err) => {
            data.claims_gap = Some(err.to_string());
            return;
        }
    };
    data.rejected = scan.invalid.len() as u64;
    let store = EvidenceStore::new(paths.clone());
    let mut evidence: BTreeMap<String, EvidenceItem> = BTreeMap::new();
    let mut gaps: BTreeSet<(String, String)> = BTreeSet::new();
    for claim in &scan.claims {
        if claim.status != CLAIM_STATUS_APPROVED {
            continue;
        }
        for id in &claim.evidence_ids {
            if evidence.contains_key(id) {
                continue;
            }
            match read_evidence(&store, &data.workspace, id) {
                Ok(item) => {
                    evidence.insert(id.clone(), item);
                }
                Err(reason) => {
                    gaps.insert((format!("Evidence {id}"), reason));
                }
            }
        }
        data.claims.push(TrustedClaim {
            id: claim.id.clone(),
            title: claim.title.clone(),
            tier: claim.tier.clone(),
            body: claim.body.clone(),
            verified_at: claim.verified_at.clone(),
            evidence_ids: claim.evidence_ids.clone(),
            supporting: claim.supporting_claim_ids.clone(),
            conflicts: claim.conflicts_with.clone(),
        });
    }
    data.claims.sort_by(|left, right| left.id.cmp(&right.id));
    data.evidence = evidence.into_values().collect();
    data.evidence_gaps = gaps.into_iter().collect();
}

/// Termination set rows plus the `verified_at` of every trusted claim,
/// newest first, capped at [`ACTIVITY_LIMIT`]. A missing set file is not an
/// error: it means no claim was ever revoked or superseded.
fn collect_activity(root: &Path, data: &mut PageData) {
    let mut rows: Vec<ActivityRow> = Vec::new();
    match crate::termination::read_set_file(root) {
        Ok(None) => {}
        Ok(Some(bytes)) => match crate::termination::parse_set(&bytes, &data.workspace) {
            Ok(entries) => {
                for entry in entries {
                    let kind = match entry.kind.as_str() {
                        crate::termination::KIND_REVOKED => "revoke",
                        crate::termination::KIND_SUPERSEDED => "supersede",
                        _ => continue,
                    };
                    rows.push(ActivityRow {
                        kind,
                        id: entry.id,
                        at: entry.at,
                    });
                }
            }
            Err(err) => data.activity_gap = Some(err.to_string()),
        },
        Err(err) => data.activity_gap = Some(err.to_string()),
    }
    for claim in &data.claims {
        if claim.verified_at.is_empty() {
            continue;
        }
        rows.push(ActivityRow {
            kind: "approved",
            id: claim.id.clone(),
            at: claim.verified_at.clone(),
        });
    }
    rows.sort_by(|left, right| right.at.cmp(&left.at).then_with(|| left.id.cmp(&right.id)));
    rows.truncate(ACTIVITY_LIMIT);
    data.activity = rows;
}

/// Lists a workspace subdirectory without following symlinks. `Ok(None)`
/// when the directory does not exist.
fn list_control_directory(dir: &Path) -> Result<Option<Vec<(String, PathBuf)>>, String> {
    let info = match std::fs::symlink_metadata(dir) {
        Ok(info) => info,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("read {}: {err}", dir.display())),
    };
    if info.file_type().is_symlink() {
        return Err(format!("{} must not be a symlink", dir.display()));
    }
    if !info.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    let entries = std::fs::read_dir(dir).map_err(|err| format!("read {}: {err}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("read {}: {err}", dir.display()))?;
        files.push((
            entry.file_name().to_string_lossy().to_string(),
            entry.path(),
        ));
    }
    files.sort();
    Ok(Some(files))
}

/// Reads one regular, non-symlink record file.
fn read_record_file(path: &Path, name: &str) -> Result<Vec<u8>, String> {
    let info = std::fs::symlink_metadata(path).map_err(|err| format!("read {name}: {err}"))?;
    if info.file_type().is_symlink() || !info.is_file() {
        return Err(format!("{name} is not a regular file"));
    }
    std::fs::read(path).map_err(|err| format!("read {name}: {err}"))
}

fn collect_approvals(root: &Path, data: &mut PageData) {
    let dir = root.join(CHALLENGE_DIRECTORY);
    let files = match list_control_directory(&dir) {
        Ok(Some(files)) => files,
        Ok(None) => return,
        Err(reason) => {
            data.approvals_gap = Some(reason);
            return;
        }
    };
    let now = chrono::Utc::now();
    for (name, path) in files {
        let Some(id) = name
            .strip_suffix(".json")
            .filter(|stem| crate::claims::is_challenge_id(stem))
        else {
            continue;
        };
        let bytes = match read_record_file(&path, &name) {
            Ok(bytes) => bytes,
            Err(reason) => {
                data.approval_gaps
                    .push((format!("Approval request {name}"), reason));
                continue;
            }
        };
        let challenge: Challenge = match serde_json::from_slice(&bytes) {
            Ok(challenge) => challenge,
            Err(err) => {
                data.approval_gaps.push((
                    format!("Approval request {name}"),
                    format!("record is malformed ({err})"),
                ));
                continue;
            }
        };
        if challenge.id != id {
            data.approval_gaps.push((
                format!("Approval request {name}"),
                format!("record id {:?} does not match its file name", challenge.id),
            ));
            continue;
        }
        if !challenge.workspace.is_empty() && challenge.workspace != data.workspace {
            continue;
        }
        if challenge.granted || challenge.consumed {
            continue;
        }
        let expires_at = match crate::clock::parse_rfc3339(&challenge.expires_at) {
            Ok(at) => at,
            Err(_) => {
                data.approval_gaps.push((
                    format!("Approval request {name}"),
                    "record has no readable expiry".to_string(),
                ));
                continue;
            }
        };
        if expires_at <= now {
            continue;
        }
        data.approvals.push(ApprovalRow {
            id: id.to_string(),
            operation: challenge.operation,
            claim_id: challenge.claim_id,
            expires_at: challenge.expires_at,
        });
    }
    data.approvals.sort_by(|left, right| {
        left.expires_at
            .cmp(&right.expires_at)
            .then_with(|| left.id.cmp(&right.id))
    });
}

/// `cmp_<32 lowercase hex>`, matching the campaign run file name contract.
fn is_campaign_run_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("cmp_") else {
        return false;
    };
    rest.len() == 32
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn collect_runs(root: &Path, data: &mut PageData) {
    let dir = root.join(CAMPAIGN_DIRECTORY);
    let files = match list_control_directory(&dir) {
        Ok(Some(files)) => files,
        Ok(None) => return,
        Err(reason) => {
            data.runs_gap = Some(reason);
            return;
        }
    };
    for (name, path) in files {
        let Some(run_id) = name
            .strip_suffix(".json")
            .filter(|stem| is_campaign_run_id(stem))
        else {
            continue;
        };
        let bytes = match read_record_file(&path, &name) {
            Ok(bytes) => bytes,
            Err(reason) => {
                data.run_gaps.push((format!("Run {name}"), reason));
                continue;
            }
        };
        let run: CampaignRun = match serde_json::from_slice(&bytes) {
            Ok(run) => run,
            Err(err) => {
                data.run_gaps
                    .push((format!("Run {name}"), format!("file is malformed ({err})")));
                continue;
            }
        };
        if run.schema != CAMPAIGN_SCHEMA_VERSION {
            data.run_gaps.push((
                format!("Run {name}"),
                format!("schema {:?} is not {CAMPAIGN_SCHEMA_VERSION:?}", run.schema),
            ));
            continue;
        }
        if run.run_id != run_id {
            data.run_gaps.push((
                format!("Run {name}"),
                format!("run_id {:?} does not match its file name", run.run_id),
            ));
            continue;
        }
        data.runs.push(RunRow {
            run_id: run.run_id.clone(),
            phase: run.phase.clone(),
            created_at: run.created_at.clone(),
            updated_at: run.updated_at.clone(),
            drafts: run
                .drafts
                .iter()
                .map(|draft| DraftRow {
                    title: draft.spec.title.clone(),
                    status: draft.status.clone(),
                    submitted_at: draft.submitted_at.clone(),
                })
                .collect(),
        });
    }
    data.runs.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.run_id.cmp(&right.run_id))
    });
}

// ---------------------------------------------------------------------------
// Page renderers
// ---------------------------------------------------------------------------

fn dashboard(paths: &Paths) -> Vec<u8> {
    let data = collect(paths);
    let (pill_class, pill_text) = if data.has_gap() {
        ("pill-gap", "unavailable".to_string())
    } else if data.claims.is_empty() {
        ("pill-warn", "no approved claims".to_string())
    } else {
        ("pill-ok", "trusted".to_string())
    };
    let meta = PageMeta {
        nav: Nav::Dashboard,
        title: "Dashboard",
        h1: "Dashboard",
        subtitle: "Trusted memory, evidence and activity in this workspace.",
        pill_class,
        pill_text: &pill_text,
    };
    render_document(&data, &meta, &dashboard_content(&data))
}

fn knowledge(paths: &Paths) -> Vec<u8> {
    let data = collect(paths);
    let (pill_class, pill_text) = if data.claims_gap.is_some() || data.workspace_gap.is_some() {
        ("pill-gap", "unavailable".to_string())
    } else if data.claims.is_empty() {
        ("pill-warn", "no approved claims".to_string())
    } else {
        ("pill-ok", "trusted".to_string())
    };
    let meta = PageMeta {
        nav: Nav::Knowledge,
        title: "Knowledge",
        h1: "Knowledge",
        subtitle: "Approved claims and the evidence they rest on.",
        pill_class,
        pill_text: &pill_text,
    };
    render_document(&data, &meta, &knowledge_content(&data))
}

fn graph(paths: &Paths) -> Vec<u8> {
    let data = collect(paths);
    let nodes = data.claims.len() + data.evidence.len();
    let (pill_class, pill_text) = if data.claims_gap.is_some() || data.workspace_gap.is_some() {
        ("pill-gap", "unavailable".to_string())
    } else if nodes == 0 {
        ("pill-warn", "empty".to_string())
    } else {
        ("pill-ok", format!("{nodes} nodes"))
    };
    let meta = PageMeta {
        nav: Nav::Graph,
        title: "Graph",
        h1: "Graph",
        subtitle: "Trusted claims, their evidence and the links between them.",
        pill_class,
        pill_text: &pill_text,
    };
    render_document(&data, &meta, &graph_content(&data))
}

fn runs(paths: &Paths) -> Vec<u8> {
    let data = collect(paths);
    let (pill_class, pill_text) = if data.runs_gap.is_some() || data.workspace_gap.is_some() {
        ("pill-gap", "unavailable".to_string())
    } else if !data.runs_known() {
        let text = if data.runs.is_empty() {
            "unavailable"
        } else {
            "partly unavailable"
        };
        ("pill-gap", text.to_string())
    } else if data.runs.is_empty() {
        ("pill-warn", "no runs".to_string())
    } else {
        (
            "pill-ok",
            format!(
                "{} run{}",
                data.runs.len(),
                if data.runs.len() == 1 { "" } else { "s" }
            ),
        )
    };
    let meta = PageMeta {
        nav: Nav::Runs,
        title: "Runs",
        h1: "Runs",
        subtitle: "Campaign runs and how their drafts progressed.",
        pill_class,
        pill_text: &pill_text,
    };
    render_document(&data, &meta, &runs_content(&data))
}

fn evidence_page(data: &PageData, id: &str) -> Option<Vec<u8>> {
    let item = data.evidence.iter().find(|item| item.id == id)?;
    let referencing: Vec<&TrustedClaim> = data
        .claims
        .iter()
        .filter(|claim| claim.evidence_ids.iter().any(|value| value == id))
        .collect();
    let mut content = String::new();
    content
        .push_str("<section class=\"card section\">\n<h2>Source</h2>\n<p class=\"evidence-meta\">");
    esc(&mut content, &item.id);
    content.push_str(" · ");
    esc(&mut content, &item.origin);
    content.push_str(" · ");
    esc(&mut content, &item.media_type);
    content.push_str("</p>\n<p class=\"muted\">captured ");
    esc(&mut content, &item.captured_at);
    content.push_str(" · ");
    content.push_str(&item.byte_length.to_string());
    content.push_str(" bytes · sha256 ");
    esc(&mut content, digest_preview(&item.sha256));
    content.push_str("</p>\n<pre class=\"evidence-content\">");
    esc(&mut content, &item.content);
    content.push_str("</pre>\n</section>\n");
    content.push_str("<section class=\"card section\">\n<h2>Referenced by</h2>\n");
    if referencing.is_empty() {
        content.push_str("<p class=\"empty\">No trusted claim references this evidence.</p>\n");
    } else {
        content.push_str("<ul class=\"claim-links\">\n");
        for claim in referencing {
            content.push_str("<li><a class=\"claim-link\" href=\"/claims#");
            esc(&mut content, &claim.id);
            content.push_str("\">");
            esc(&mut content, &claim.title);
            content.push_str("</a></li>\n");
        }
        content.push_str("</ul>\n");
    }
    content.push_str("</section>");
    let meta = PageMeta {
        nav: Nav::None,
        title: "Evidence",
        h1: id,
        subtitle: "Immutable snapshot referenced by a trusted claim.",
        pill_class: "pill-ok",
        pill_text: "trusted",
    };
    Some(render_document(data, &meta, &content))
}

// ---------------------------------------------------------------------------
// Shell
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Nav {
    Dashboard,
    Knowledge,
    Graph,
    Runs,
    None,
}

struct PageMeta<'a> {
    nav: Nav,
    title: &'a str,
    h1: &'a str,
    subtitle: &'a str,
    pill_class: &'a str,
    pill_text: &'a str,
}

fn esc(out: &mut String, value: &str) {
    out.push_str(&escape_html(value));
}

fn digest_preview(digest: &str) -> &str {
    digest.get(..DIGEST_PREVIEW).unwrap_or(digest)
}

fn gap_block(out: &mut String, what: &str, reason: &str) {
    out.push_str("<p class=\"gap\">");
    esc(out, what);
    out.push_str(" unavailable: ");
    esc(out, reason);
    out.push_str("</p>\n");
}

fn nav_links(out: &mut String, current: Nav) {
    let items = [
        (Nav::Dashboard, "/dashboard", "Dashboard"),
        (Nav::Knowledge, "/claims", "Knowledge"),
        (Nav::Graph, "/graph", "Graph"),
        (Nav::Runs, "/runs", "Runs"),
    ];
    for (nav, href, label) in items {
        out.push_str("<a class=\"nav-item\" href=\"");
        out.push_str(href);
        out.push('"');
        if nav == current {
            out.push_str(" aria-current=\"page\"");
        }
        out.push('>');
        out.push_str(label);
        out.push_str("</a>\n");
    }
}

fn render_document(data: &PageData, meta: &PageMeta<'_>, content: &str) -> Vec<u8> {
    let mut out = String::with_capacity(content.len() + 8192);
    out.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"UTF-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n<title>");
    esc(&mut out, meta.title);
    out.push_str(" · zbrain viewer</title>\n<link rel=\"stylesheet\" href=\"/style.css\">\n</head>\n<body>\n<div class=\"app\">\n<aside class=\"side\">\n<a class=\"brand\" href=\"/\">zbrain</a>\n<p class=\"group\">Workspace</p>\n<nav class=\"nav\" aria-label=\"Workspace\">\n");
    nav_links(&mut out, meta.nav);
    out.push_str("</nav>\n<p class=\"workspace-name\">");
    if data.workspace.is_empty() {
        out.push_str("no workspace");
    } else {
        out.push_str("workspace: ");
        esc(&mut out, &data.workspace);
    }
    out.push_str("</p>\n</aside>\n<main class=\"main\" id=\"app\">\n<header class=\"page-header\">\n<div><h1>");
    esc(&mut out, meta.h1);
    out.push_str("</h1><p class=\"subtitle\">");
    esc(&mut out, meta.subtitle);
    out.push_str("</p></div>\n<span class=\"pill ");
    out.push_str(meta.pill_class);
    out.push_str("\">");
    esc(&mut out, meta.pill_text);
    out.push_str("</span>\n</header>\n");
    out.push_str(content);
    out.push_str("\n</main>\n<aside class=\"rail\" aria-label=\"Activity\">\n");
    render_activity(&mut out, data);
    render_approvals(&mut out, data);
    out.push_str("</aside>\n</div>\n</body>\n</html>\n");
    out.into_bytes()
}

fn render_activity(out: &mut String, data: &PageData) {
    out.push_str("<section class=\"card\"><h2 class=\"label\">Activity</h2>\n");
    if let Some(reason) = &data.activity_gap {
        gap_block(out, "Termination activity", reason);
    }
    if let Some(reason) = &data.claims_gap {
        gap_block(out, "Approval activity", reason);
    }
    if data.activity.is_empty() {
        if data.activity_gap.is_none() && data.claims_gap.is_none() && data.workspace_gap.is_none()
        {
            out.push_str("<p class=\"empty\">No activity yet.</p>\n");
        }
    } else {
        out.push_str("<ul class=\"activity\">\n");
        for row in &data.activity {
            out.push_str("<li class=\"activity-row\"><span class=\"activity-kind\">");
            out.push_str(row.kind);
            out.push_str("</span><a href=\"/claims#");
            esc(out, &row.id);
            out.push_str("\">");
            esc(out, &row.id);
            out.push_str("</a><time datetime=\"");
            esc(out, &row.at);
            out.push_str("\">");
            esc(out, &row.at);
            out.push_str("</time></li>\n");
        }
        out.push_str("</ul>\n");
    }
    out.push_str("</section>\n");
}

fn render_approvals(out: &mut String, data: &PageData) {
    out.push_str("<section class=\"card approval\"><h2 class=\"label\">Approval requests</h2>\n");
    if let Some(reason) = &data.approvals_gap {
        gap_block(out, "Approval requests", reason);
    }
    for (what, reason) in &data.approval_gaps {
        gap_block(out, what, reason);
    }
    if data.approvals.is_empty() {
        if data.approvals_known() {
            out.push_str("<p class=\"empty\">No pending approval requests.</p>\n");
        }
    } else {
        out.push_str("<ul class=\"approvals\">\n");
        for request in &data.approvals {
            out.push_str("<li class=\"approval-item\"><h3>");
            esc(out, &request.operation);
            out.push_str(" · ");
            esc(out, &request.claim_id);
            out.push_str("</h3>\n<p class=\"muted\">expires <time datetime=\"");
            esc(out, &request.expires_at);
            out.push_str("\">");
            esc(out, &request.expires_at);
            out.push_str("</time></p>\n<p class=\"muted\">challenge <code>");
            esc(out, &request.id);
            out.push_str("</code></p>\n<p class=\"muted\">Inspect: <code>zbrain approval show ");
            esc(out, &request.id);
            out.push_str(
                "</code></p>\n<p class=\"warn\">Grant in a terminal: <code>zbrain approval grant ",
            );
            esc(out, &request.id);
            out.push_str("</code></p></li>\n");
        }
        out.push_str("</ul>\n");
    }
    out.push_str("</section>\n");
}

fn push_workspace_gap(out: &mut String, data: &PageData) {
    if let Some(reason) = &data.workspace_gap {
        gap_block(out, "Workspace", reason);
    }
}

// ---------------------------------------------------------------------------
// Dashboard
// ---------------------------------------------------------------------------

fn stat_card(out: &mut String, label: &str, value: Option<String>, muted: &str) {
    out.push_str("<article class=\"card stat\"><p class=\"label\">");
    esc(out, label);
    out.push_str("</p><p class=\"value\">");
    match value {
        Some(value) => esc(out, &value),
        None => out.push('—'),
    }
    out.push_str("</p><p class=\"muted\">");
    esc(out, muted);
    out.push_str("</p></article>\n");
}

fn count_value(count: Option<u64>) -> Option<String> {
    count.map(|value| value.to_string())
}

fn dashboard_content(data: &PageData) -> String {
    let mut out = String::new();
    push_workspace_gap(&mut out, data);
    let claims_known = data.claims_gap.is_none() && data.workspace_gap.is_none();
    out.push_str("<section class=\"cards\">\n");
    stat_card(
        &mut out,
        "Trusted claims",
        count_value(claims_known.then_some(data.claims.len() as u64)),
        "approved and verified",
    );
    stat_card(
        &mut out,
        "Rejected claims",
        count_value(claims_known.then_some(data.rejected)),
        "failed validation",
    );
    stat_card(
        &mut out,
        "Evidence",
        count_value(claims_known.then_some(data.evidence.len() as u64)),
        "referenced by trusted claims",
    );
    stat_card(
        &mut out,
        "Gaps",
        count_value(data.gap_count),
        "unanswered questions logged",
    );
    let runs_known = data.runs_known();
    let runs_muted = if !runs_known {
        "unavailable".to_string()
    } else {
        format!("{} active", data.active_runs())
    };
    stat_card(
        &mut out,
        "Runs",
        count_value(runs_known.then_some(data.runs.len() as u64)),
        &runs_muted,
    );
    stat_card(
        &mut out,
        "Pending approvals",
        count_value(
            data.approvals_known()
                .then_some(data.approvals.len() as u64),
        ),
        if data.approvals_known() {
            "owner grants pending"
        } else {
            "unavailable"
        },
    );
    out.push_str("</section>\n");
    if let Some(reason) = &data.claims_gap {
        gap_block(&mut out, "Trusted claims", reason);
    }
    for (what, reason) in &data.evidence_gaps {
        gap_block(&mut out, what, reason);
    }
    if let Some(reason) = &data.gap_count_gap {
        gap_block(&mut out, "Gap ledger", reason);
    }
    if let Some(reason) = &data.runs_gap {
        gap_block(&mut out, "Campaign runs", reason);
    }
    for (what, reason) in &data.run_gaps {
        gap_block(&mut out, what, reason);
    }
    out
}

// ---------------------------------------------------------------------------
// Knowledge
// ---------------------------------------------------------------------------

fn knowledge_content(data: &PageData) -> String {
    let mut out = String::new();
    push_workspace_gap(&mut out, data);
    if let Some(reason) = &data.claims_gap {
        gap_block(&mut out, "Trusted claims", reason);
    }
    out.push_str("<section class=\"card section\">\n<h2>Trusted claims</h2>\n");
    if data.claims.is_empty() {
        if data.claims_gap.is_none() && data.workspace_gap.is_none() {
            out.push_str(
                "<p class=\"empty\">No approved claims in this workspace yet. A draft becomes \
                 trusted memory only after `zbrain claim approve`.</p>\n",
            );
        }
    } else {
        let trusted: BTreeSet<&str> = data.claims.iter().map(|claim| claim.id.as_str()).collect();
        out.push_str("<ul class=\"claims\">\n");
        for claim in &data.claims {
            claim_html(&mut out, claim, data, &trusted);
        }
        out.push_str("</ul>\n");
    }
    out.push_str("</section>\n");
    for (what, reason) in &data.evidence_gaps {
        gap_block(&mut out, what, reason);
    }
    out
}

fn claim_html(out: &mut String, claim: &TrustedClaim, data: &PageData, trusted: &BTreeSet<&str>) {
    out.push_str("\n<li class=\"claim\" id=\"");
    esc(out, &claim.id);
    out.push_str("\">\n<h3 class=\"claim-title\">");
    esc(out, &claim.title);
    out.push_str("</h3>\n<p class=\"claim-meta\">");
    esc(out, &claim.id);
    out.push_str(" · ");
    esc(out, &claim.tier);
    out.push_str(" · approved</p>\n<div class=\"claim-body\">");
    esc(out, &claim.body);
    out.push_str("</div>\n");
    let links: Vec<(&str, &str)> = claim
        .supporting
        .iter()
        .filter(|id| id.as_str() != claim.id.as_str() && trusted.contains(id.as_str()))
        .map(|id| ("supports", id.as_str()))
        .chain(
            claim
                .conflicts
                .iter()
                .filter(|id| id.as_str() != claim.id.as_str() && trusted.contains(id.as_str()))
                .map(|id| ("conflicts with", id.as_str())),
        )
        .collect();
    if !links.is_empty() {
        out.push_str("<ul class=\"claim-links\">\n");
        for (label, id) in links {
            out.push_str("<li><a class=\"claim-link\" href=\"#");
            esc(out, id);
            out.push_str("\">");
            esc(out, label);
            out.push(' ');
            esc(out, id);
            out.push_str("</a></li>\n");
        }
        out.push_str("</ul>\n");
    }
    if !claim.evidence_ids.is_empty() {
        out.push_str("\n<div class=\"evidence-list\">\n<h4>Evidence</h4>\n");
        for id in &claim.evidence_ids {
            match data.evidence.iter().find(|item| &item.id == id) {
                Some(item) => {
                    out.push_str("\n<div class=\"evidence\">\n<p class=\"evidence-meta\"><a class=\"evidence-link\" href=\"/evidence/");
                    esc(out, &item.id);
                    out.push_str("\">");
                    esc(out, &item.id);
                    out.push_str("</a> · ");
                    esc(out, &item.origin);
                    out.push_str(" · ");
                    esc(out, &item.media_type);
                    out.push_str("</p>\n<pre class=\"evidence-content\">");
                    esc(out, &item.content);
                    out.push_str("</pre>\n</div>\n");
                }
                None => {
                    out.push_str("\n<p class=\"gap\">Evidence ");
                    esc(out, id);
                    out.push_str(" unavailable: not readable in this workspace</p>\n");
                }
            }
        }
        out.push_str("\n</div>\n");
    }
    out.push_str("\n</li>\n");
}

// ---------------------------------------------------------------------------
// Graph
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum NodeKind {
    Claim,
    Evidence,
}

struct GraphNode {
    id: String,
    label: String,
    kind: NodeKind,
    x: f64,
    y: f64,
}

struct GraphEdge {
    from: String,
    relation: &'static str,
    to: String,
    to_kind: NodeKind,
}

fn node_label(kind: NodeKind, id: &str, title: &str) -> String {
    const LABEL_LIMIT: usize = 22;
    let source = match kind {
        NodeKind::Claim if !title.is_empty() => title,
        _ => id,
    };
    if source.chars().count() <= LABEL_LIMIT {
        return source.to_string();
    }
    let mut label: String = source.chars().take(LABEL_LIMIT - 1).collect();
    label.push('…');
    label
}

/// Deterministic circle layout: nodes are placed in sorted id order,
/// clockwise from the top of the circle.
fn circle_positions(count: usize, radius: f64) -> Vec<(f64, f64)> {
    let center_x = GRAPH_WIDTH / 2.0;
    let center_y = GRAPH_HEIGHT / 2.0;
    let step = std::f64::consts::TAU / count.max(1) as f64;
    (0..count)
        .map(|index| {
            let angle = index as f64 * step - std::f64::consts::FRAC_PI_2;
            (
                center_x + radius * angle.cos(),
                center_y + radius * angle.sin(),
            )
        })
        .collect()
}

fn graph_model(data: &PageData) -> (Vec<GraphNode>, Vec<GraphEdge>) {
    let claim_positions = circle_positions(data.claims.len(), GRAPH_CLAIM_RADIUS);
    let evidence_positions = circle_positions(data.evidence.len(), GRAPH_EVIDENCE_RADIUS);
    let mut nodes: Vec<GraphNode> = Vec::new();
    let mut known: BTreeSet<&str> = BTreeSet::new();
    for (claim, (x, y)) in data.claims.iter().zip(claim_positions) {
        known.insert(claim.id.as_str());
        nodes.push(GraphNode {
            id: claim.id.clone(),
            label: node_label(NodeKind::Claim, &claim.id, &claim.title),
            kind: NodeKind::Claim,
            x,
            y,
        });
    }
    for (item, (x, y)) in data.evidence.iter().zip(evidence_positions) {
        known.insert(item.id.as_str());
        nodes.push(GraphNode {
            id: item.id.clone(),
            label: node_label(NodeKind::Evidence, &item.id, ""),
            kind: NodeKind::Evidence,
            x,
            y,
        });
    }
    let mut edges: BTreeSet<(String, &'static str, String)> = BTreeSet::new();
    for claim in &data.claims {
        for (relation, targets) in [
            ("support", &claim.supporting),
            ("conflict", &claim.conflicts),
            ("evidence", &claim.evidence_ids),
        ] {
            for target in targets {
                if target == &claim.id || !known.contains(target.as_str()) {
                    continue;
                }
                edges.insert((claim.id.clone(), relation, target.clone()));
            }
        }
    }
    let edges = edges
        .into_iter()
        .map(|(from, relation, to)| GraphEdge {
            from,
            relation,
            to,
            to_kind: if relation == "evidence" {
                NodeKind::Evidence
            } else {
                NodeKind::Claim
            },
        })
        .collect();
    (nodes, edges)
}

fn node_href(kind: NodeKind, id: &str) -> String {
    match kind {
        NodeKind::Claim => format!("/claims#{id}"),
        NodeKind::Evidence => format!("/evidence/{id}"),
    }
}

fn graph_content(data: &PageData) -> String {
    let mut out = String::new();
    push_workspace_gap(&mut out, data);
    if let Some(reason) = &data.claims_gap {
        gap_block(&mut out, "Trusted claims", reason);
    }
    let (nodes, edges) = graph_model(data);
    out.push_str("<section class=\"card section\">\n<h2>Trusted memory</h2>\n");
    if nodes.is_empty() {
        if data.claims_gap.is_none() && data.workspace_gap.is_none() {
            out.push_str(
                "<p class=\"empty\">No trusted claims to graph. Approve a claim to see it here.</p>\n",
            );
        }
        out.push_str("</section>\n");
        return out;
    }
    let positions: BTreeMap<&str, (f64, f64)> = nodes
        .iter()
        .map(|node| (node.id.as_str(), (node.x, node.y)))
        .collect();
    out.push_str("<figure class=\"graph\">\n<svg class=\"graph-svg\" viewBox=\"0 0 720 420\" role=\"img\" aria-label=\"Trusted claims and their evidence\">\n");
    for edge in &edges {
        let (Some(from), Some(to)) = (
            positions.get(edge.from.as_str()),
            positions.get(edge.to.as_str()),
        ) else {
            continue;
        };
        out.push_str("<line class=\"edge edge-");
        out.push_str(edge.relation);
        out.push_str("\" x1=\"");
        out.push_str(&format!("{:.1}", from.0));
        out.push_str("\" y1=\"");
        out.push_str(&format!("{:.1}", from.1));
        out.push_str("\" x2=\"");
        out.push_str(&format!("{:.1}", to.0));
        out.push_str("\" y2=\"");
        out.push_str(&format!("{:.1}", to.1));
        out.push_str("\"/>\n");
    }
    for node in &nodes {
        out.push_str("<a class=\"node ");
        out.push_str(match node.kind {
            NodeKind::Claim => "node-claim",
            NodeKind::Evidence => "node-evidence",
        });
        out.push_str("\" href=\"");
        esc(&mut out, &node_href(node.kind, &node.id));
        out.push_str("\"><title>");
        esc(&mut out, &node.id);
        out.push_str("</title><circle cx=\"");
        out.push_str(&format!("{:.1}", node.x));
        out.push_str("\" cy=\"");
        out.push_str(&format!("{:.1}", node.y));
        out.push_str("\" r=\"");
        out.push_str(match node.kind {
            NodeKind::Claim => "9",
            NodeKind::Evidence => "6",
        });
        out.push_str("\"/><text class=\"node-label\" x=\"");
        out.push_str(&format!("{:.1}", node.x));
        out.push_str("\" y=\"");
        out.push_str(&format!("{:.1}", node.y - 14.0));
        out.push_str("\" text-anchor=\"middle\">");
        esc(&mut out, &node.label);
        out.push_str("</text></a>\n");
    }
    out.push_str("</svg>\n</figure>\n</section>\n");
    out.push_str("<section class=\"card section\">\n<h2>Edges</h2>\n");
    if edges.is_empty() {
        out.push_str("<p class=\"empty\">No relationships recorded between trusted claims.</p>\n");
    } else {
        out.push_str("<table class=\"edges\">\n<thead>\n<tr><th>From</th><th>Relation</th><th>To</th></tr>\n</thead>\n<tbody>\n");
        for edge in &edges {
            out.push_str("<tr><td><a href=\"");
            esc(&mut out, &node_href(NodeKind::Claim, &edge.from));
            out.push_str("\">");
            esc(&mut out, &edge.from);
            out.push_str("</a></td><td>");
            out.push_str(edge.relation);
            out.push_str("</td><td><a href=\"");
            esc(&mut out, &node_href(edge.to_kind, &edge.to));
            out.push_str("\">");
            esc(&mut out, &edge.to);
            out.push_str("</a></td></tr>\n");
        }
        out.push_str("</tbody>\n</table>\n");
    }
    out.push_str("</section>\n");
    out
}

// ---------------------------------------------------------------------------
// Runs
// ---------------------------------------------------------------------------

fn runs_content(data: &PageData) -> String {
    let mut out = String::new();
    push_workspace_gap(&mut out, data);
    if let Some(reason) = &data.runs_gap {
        gap_block(&mut out, "Campaign runs", reason);
    }
    for (what, reason) in &data.run_gaps {
        gap_block(&mut out, what, reason);
    }
    if data.runs.is_empty() {
        // An unreadable directory or record is a gap, not an empty run list.
        if data.runs_known() {
            out.push_str(
                "<section class=\"card section\">\n<p class=\"empty\">No campaign runs in this workspace.</p>\n</section>\n",
            );
        }
        return out;
    }
    for run in &data.runs {
        run_html(&mut out, run);
    }
    out
}

fn draft_step_class(status: &str) -> &'static str {
    match status {
        CAMPAIGN_DRAFT_STATUS_SUBMITTED => "step-submitted",
        CAMPAIGN_DRAFT_STATUS_SUPERSEDED_BY_OWNER => "step-superseded",
        _ => "step-pending",
    }
}

fn run_html(out: &mut String, run: &RunRow) {
    let submitted = run
        .drafts
        .iter()
        .filter(|draft| draft.status == CAMPAIGN_DRAFT_STATUS_SUBMITTED)
        .count();
    let pending = run
        .drafts
        .iter()
        .filter(|draft| draft.status == CAMPAIGN_DRAFT_STATUS_PENDING)
        .count();
    let superseded = run.drafts.len() - submitted - pending;
    out.push_str("\n<section class=\"card section run\">\n<h2>");
    esc(out, &run.run_id);
    out.push_str(" · ");
    esc(out, &run.phase);
    out.push_str("</h2>\n<p class=\"muted\">created ");
    esc(out, &run.created_at);
    out.push_str(" · updated ");
    esc(out, &run.updated_at);
    out.push_str(" · ");
    out.push_str(&run.drafts.len().to_string());
    out.push_str(" drafts · ");
    out.push_str(&pending.to_string());
    out.push_str(" pending · ");
    out.push_str(&submitted.to_string());
    out.push_str(" submitted · ");
    out.push_str(&superseded.to_string());
    out.push_str(" superseded</p>\n");
    if run.drafts.is_empty() {
        out.push_str("<p class=\"empty\">This run has no drafts.</p>\n</section>\n");
        return;
    }
    out.push_str("<ol class=\"timeline\">\n");
    for (index, draft) in run.drafts.iter().enumerate() {
        out.push_str("<li class=\"step ");
        out.push_str(draft_step_class(&draft.status));
        out.push_str("\"><span class=\"dot\"></span>\n<div><b class=\"step-title\">");
        if draft.title.is_empty() {
            out.push('#');
            out.push_str(&index.to_string());
        } else {
            esc(out, &draft.title);
        }
        out.push_str("</b><svg class=\"bar\" viewBox=\"0 0 100 8\" preserveAspectRatio=\"none\"><rect class=\"bar-track\" width=\"100\" height=\"8\"/><rect class=\"bar-fill\" width=\"");
        out.push_str(if draft.status == CAMPAIGN_DRAFT_STATUS_SUBMITTED {
            "100"
        } else {
            "0"
        });
        out.push_str("\" height=\"8\"/></svg></div>\n<small class=\"step-state\">");
        esc(out, &draft.status);
        out.push_str("</small></li>\n");
    }
    out.push_str("</ol>\n");
    waterfall_html(out, run);
    out.push_str("</section>\n");
}

fn waterfall_html(out: &mut String, run: &RunRow) {
    let Ok(created_at) = crate::clock::parse_rfc3339(&run.created_at) else {
        gap_block(
            out,
            &format!("Run {} timeline", run.run_id),
            "created_at is not an RFC3339 timestamp",
        );
        return;
    };
    let offsets: Vec<Option<i64>> = run
        .drafts
        .iter()
        .map(|draft| {
            if draft.submitted_at.is_empty() {
                return None;
            }
            crate::clock::parse_rfc3339(&draft.submitted_at)
                .ok()
                .map(|at| (at - created_at).num_seconds().max(0))
        })
        .collect();
    // The waterfall spans the run window: from `created_at` to the newest
    // submission, extended by `updated_at` when it is readable. `span` is
    // always strictly past the last submission so its bar keeps a width.
    let window_end = crate::clock::parse_rfc3339(&run.updated_at)
        .ok()
        .map(|at| (at - created_at).num_seconds())
        .filter(|seconds| *seconds > 0);
    let last = offsets.iter().flatten().copied().max().unwrap_or(0);
    let span = window_end
        .unwrap_or(0)
        .max(last + (last / 10).max(1))
        .max(1);
    out.push_str("<div class=\"waterfall\">\n");
    for (index, offset) in offsets.iter().enumerate() {
        out.push_str("<div class=\"span-row\"><b class=\"span-label\">#");
        out.push_str(&index.to_string());
        out.push_str("</b>");
        match offset {
            None => out.push_str("<p class=\"empty\">not submitted</p>"),
            Some(offset) => {
                let next = offsets
                    .iter()
                    .skip(index + 1)
                    .flatten()
                    .copied()
                    .find(|value| value > offset)
                    .unwrap_or(span);
                let duration = (next - offset).max(1);
                let start = *offset as f64 / span as f64 * 100.0;
                let mut width = duration as f64 / span as f64 * 100.0;
                if width < 2.0 {
                    width = 2.0;
                }
                if start + width > 100.0 {
                    width = (100.0 - start).max(0.0);
                }
                out.push_str("<svg class=\"span-bar\" viewBox=\"0 0 100 8\" preserveAspectRatio=\"none\"><rect class=\"span-fill\" x=\"");
                out.push_str(&format!("{start:.1}"));
                out.push_str("\" width=\"");
                out.push_str(&format!("{width:.1}"));
                out.push_str("\" height=\"8\"/></svg><small class=\"span-time\">+");
                out.push_str(&offset.to_string());
                out.push_str("s</small>");
            }
        }
        out.push_str("</div>\n");
    }
    out.push_str("</div>\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::tests::{
        add_claim, add_evidence, add_linked_claim, add_unapproved_claim, bare_paths, fixture_paths,
    };
    use std::collections::BTreeMap as SnapshotMap;

    const CLAIM_OK: &str = "clm_11111111111111111111111111111111";
    const CLAIM_OTHER: &str = "clm_22222222222222222222222222222222";
    const CLAIM_HOSTILE: &str = "clm_33333333333333333333333333333333";
    const CHALLENGE: &str = "chg_cccccccccccccccccccccccccccccccc";

    fn page(paths: &Paths, path: &str) -> String {
        let rendered = route(paths, path).unwrap_or_else(|| panic!("no page route for {path}"));
        assert_eq!(rendered.status, 200, "{path}");
        assert_eq!(rendered.content_type, HTML_CONTENT_TYPE, "{path}");
        String::from_utf8(rendered.body).unwrap()
    }

    fn assert_clean_markup(path: &str, body: &str) {
        assert!(!body.contains("<script"), "{path} has a script tag");
        assert!(!body.contains("style="), "{path} has an inline style");
        assert!(!body.contains("<style"), "{path} has a style block");
    }

    #[test]
    fn every_page_route_serves_the_shared_shell() {
        let (_dir, paths) = fixture_paths("pages-shell");
        add_claim(
            &paths,
            CLAIM_OK,
            "Deploy window",
            "the deploy window is tuesday\n",
            Vec::new(),
        );
        for (path, current, h1) in [
            ("/", "/dashboard", "Dashboard"),
            ("/dashboard", "/dashboard", "Dashboard"),
            ("/claims", "/claims", "Knowledge"),
            ("/graph", "/graph", "Graph"),
            ("/runs", "/runs", "Runs"),
        ] {
            let body = page(&paths, path);
            for (href, label) in [
                ("/dashboard", "Dashboard"),
                ("/claims", "Knowledge"),
                ("/graph", "Graph"),
                ("/runs", "Runs"),
            ] {
                assert!(
                    body.contains(&format!("<a class=\"nav-item\" href=\"{href}\"")),
                    "{path} missing nav link {href}"
                );
                assert!(body.contains(label), "{path} missing nav label {label}");
            }
            assert!(
                body.contains(&format!(
                    "<a class=\"nav-item\" href=\"{current}\" aria-current=\"page\">"
                )),
                "{path} does not mark {current} current"
            );
            assert_eq!(
                body.matches("aria-current=\"page\"").count(),
                1,
                "{path} must mark exactly one nav item"
            );
            assert!(body.contains("<aside class=\"rail\" aria-label=\"Activity\">"));
            assert!(body.contains("<p class=\"group\">Workspace</p>"));
            assert!(body.contains("workspace: research"));
            assert!(body.contains("<link rel=\"stylesheet\" href=\"/style.css\">"));
            assert!(body.contains(&format!("<h1>{h1}</h1>")), "{path}");
            assert!(
                body.contains("class=\"pill pill-"),
                "{path} has no state pill"
            );
            assert_clean_markup(path, &body);
        }
    }

    #[test]
    fn evidence_page_requires_a_trusted_reference() {
        let (dir, paths) = fixture_paths("pages-evidence");
        let source = dir.join("source.html");
        std::fs::write(
            &source,
            "<h1>Evidence header</h1>\n<p>raw <b>bold</b> text</p>",
        )
        .unwrap();
        let referenced = add_evidence(&paths, &source, "file://source.html", "text/html");
        let orphan_source = dir.join("orphan.txt");
        std::fs::write(&orphan_source, "orphan body\n").unwrap();
        let orphan = add_evidence(&paths, &orphan_source, "file://orphan.txt", "text/plain");
        add_claim(
            &paths,
            CLAIM_OK,
            "Deploy window",
            "the deploy window is tuesday\n",
            vec![referenced.clone()],
        );

        let body = page(&paths, &format!("/evidence/{referenced}"));
        assert!(
            body.contains(&format!("<h1>{referenced}</h1>")),
            "evidence page h1 must be the evidence id: {body}"
        );
        assert!(body.contains("&lt;h1&gt;Evidence header&lt;/h1&gt;"));
        assert!(body.contains(CLAIM_OK), "referencing claim missing: {body}");
        assert_clean_markup("/evidence", &body);

        let orphan_response = route(&paths, &format!("/evidence/{orphan}")).unwrap();
        assert_eq!(orphan_response.status, 404);
        assert_eq!(orphan_response.content_type, TEXT_CONTENT_TYPE);
        assert_eq!(orphan_response.body, b"404 page not found\n");
        for bad in [
            "/evidence/".to_string(),
            "/evidence/evd_not-a-real-id".to_string(),
            format!("/evidence/{referenced}/extra"),
        ] {
            assert_eq!(route(&paths, &bad).unwrap().status, 404, "{bad}");
        }
        assert!(route(&paths, "/evidence").is_none());
    }

    #[test]
    fn hostile_claim_title_is_escaped_everywhere() {
        let (_dir, paths) = fixture_paths("pages-escape");
        add_claim(
            &paths,
            CLAIM_HOSTILE,
            "<script>alert('xss')</script><img src=x onerror=alert(1)>",
            "Safe text <script>alert('xss')</script>\n<img src=x onerror=alert(1)>",
            Vec::new(),
        );
        let knowledge = page(&paths, "/claims");
        assert!(
            knowledge.contains("&lt;script&gt;alert(&#39;xss&#39;)&lt;/script&gt;"),
            "{knowledge}"
        );
        assert!(!knowledge.contains("<script>alert('xss')</script>"));
        assert!(!knowledge.contains("<img src=x"), "{knowledge}");
        for path in ["/", "/dashboard", "/claims", "/graph", "/runs"] {
            let body = page(&paths, path);
            assert_clean_markup(path, &body);
            assert!(!body.contains("<img src=x"), "{path} injected markup");
        }
    }

    #[test]
    fn empty_workspace_pages_use_explicit_empty_states() {
        let (_dir, paths) = fixture_paths("pages-empty");
        let dashboard = page(&paths, "/dashboard");
        assert!(
            dashboard.contains("<p class=\"value\">0</p>"),
            "{dashboard}"
        );
        assert!(dashboard.contains("<p class=\"empty\">No activity yet.</p>"));
        assert!(dashboard.contains("<p class=\"empty\">No pending approval requests.</p>"));
        assert_clean_markup("/dashboard", &dashboard);
        let claims = page(&paths, "/claims");
        assert!(claims.contains("class=\"empty\""), "{claims}");
        assert!(!claims.contains("class=\"claim\""), "{claims}");
        let graph = page(&paths, "/graph");
        assert!(graph.contains("class=\"empty\""), "{graph}");
        let runs = page(&paths, "/runs");
        assert!(
            runs.contains("No campaign runs in this workspace."),
            "{runs}"
        );
    }

    #[test]
    fn workspace_without_a_default_renders_a_gap_not_a_panic() {
        let (_dir, paths) = bare_paths("pages-no-workspace");
        let dashboard = page(&paths, "/dashboard");
        assert!(dashboard.contains("class=\"gap\""), "{dashboard}");
        assert!(dashboard.contains("no workspace"), "{dashboard}");
        // An unavailable workspace is unknown, never zero or empty.
        assert!(
            !dashboard.contains("<p class=\"value\">0</p>"),
            "{dashboard}"
        );
        for path in ["/dashboard", "/claims", "/graph", "/runs"] {
            let body = page(&paths, path);
            assert!(body.contains("class=\"gap\""), "{path}: {body}");
            assert!(!body.contains("class=\"empty\""), "{path}: {body}");
            assert_clean_markup(path, &body);
        }
    }

    #[test]
    fn malformed_campaign_file_renders_a_gap_row() {
        let (_dir, paths) = fixture_paths("pages-bad-run");
        let campaigns = paths
            .workspaces_dir
            .join("research")
            .join(CAMPAIGN_DIRECTORY);
        std::fs::create_dir_all(&campaigns).unwrap();
        std::fs::write(
            campaigns.join("cmp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.json"),
            b"{ not json",
        )
        .unwrap();
        let body = page(&paths, "/runs");
        assert!(body.contains("class=\"gap\""), "{body}");
        assert!(
            body.contains("cmp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.json"),
            "gap must name the file: {body}"
        );
        // An unreadable record means the run list is unknown, not empty.
        assert!(!body.contains("No campaign runs"), "{body}");
        assert!(body.contains("pill-gap"), "{body}");
        assert_clean_markup("/runs", &body);
        let dashboard = page(&paths, "/dashboard");
        assert!(
            dashboard.contains("<p class=\"label\">Runs</p><p class=\"value\">\u{2014}</p>"),
            "{dashboard}"
        );
    }

    #[test]
    fn malformed_challenge_file_hides_the_pending_count() {
        let (_dir, paths) = fixture_paths("pages-bad-challenge");
        let challenges = paths
            .workspaces_dir
            .join("research")
            .join(CHALLENGE_DIRECTORY);
        std::fs::create_dir_all(&challenges).unwrap();
        std::fs::write(
            challenges.join("chg_ffffffffffffffffffffffffffffffff.json"),
            b"not json",
        )
        .unwrap();
        let dashboard = page(&paths, "/dashboard");
        assert!(dashboard.contains("class=\"gap\""), "{dashboard}");
        assert!(
            dashboard.contains(
                "<p class=\"label\">Pending approvals</p><p class=\"value\">\u{2014}</p>"
            ),
            "{dashboard}"
        );
        assert!(
            !dashboard.contains("No pending approval requests."),
            "{dashboard}"
        );
    }

    #[test]
    fn pending_termination_intent_hides_the_activity_empty_state() {
        let (_dir, paths) = fixture_paths("pages-pending-intent");
        add_claim(
            &paths,
            CLAIM_OK,
            "Deploy window",
            "the deploy window is tuesday\n",
            Vec::new(),
        );
        let intent =
            crate::termination::intent_path(&paths.key_dir, &paths.runtime_dir, "research")
                .unwrap();
        std::fs::write(&intent, b"").unwrap();
        let dashboard = page(&paths, "/dashboard");
        assert!(
            dashboard.contains("Approval activity unavailable"),
            "{dashboard}"
        );
        assert!(!dashboard.contains("No activity yet."), "{dashboard}");
        assert!(!dashboard.contains("class=\"activity-row\""), "{dashboard}");
    }

    #[test]
    fn campaign_run_renders_timeline_and_waterfall() {
        let (_dir, paths) = fixture_paths("pages-run");
        let campaigns = paths
            .workspaces_dir
            .join("research")
            .join(CAMPAIGN_DIRECTORY);
        std::fs::create_dir_all(&campaigns).unwrap();
        let run_id = "cmp_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let run = serde_json::json!({
            "schema": CAMPAIGN_SCHEMA_VERSION,
            "run_id": run_id,
            "phase": "drafting",
            "created_at": "2026-08-01T09:00:00Z",
            "updated_at": "2026-08-01T09:10:00Z",
            "drafts": [
                {"spec": {"title": "First draft"}, "status": "submitted",
                 "claim_id": CLAIM_OK, "submitted_at": "2026-08-01T09:04:00Z"},
                {"spec": {"title": "Second draft"}, "status": "pending"},
                {"spec": {"title": "Third draft"}, "status": "superseded-by-owner"}
            ]
        });
        std::fs::write(
            campaigns.join(format!("{run_id}.json")),
            serde_json::to_vec(&run).unwrap(),
        )
        .unwrap();
        let body = page(&paths, "/runs");
        assert!(body.contains(&format!("{run_id} · drafting")), "{body}");
        assert!(body.contains("class=\"timeline\""), "{body}");
        assert!(body.contains("step step-submitted"), "{body}");
        assert!(body.contains("step step-pending"), "{body}");
        assert!(body.contains("step step-superseded"), "{body}");
        assert!(
            body.contains("<rect class=\"bar-fill\" width=\"100\" height=\"8\"/>"),
            "{body}"
        );
        assert!(
            body.contains("<rect class=\"bar-fill\" width=\"0\" height=\"8\"/>"),
            "{body}"
        );
        assert!(body.contains("class=\"waterfall\""), "{body}");
        assert!(body.contains("+240s"), "waterfall offset missing: {body}");
        assert!(
            body.contains("<rect class=\"span-fill\" x=\"40.0\" width=\"60.0\" height=\"8\"/>"),
            "waterfall must scale to the run window: {body}"
        );
        assert!(body.contains("not submitted"), "{body}");
        assert_clean_markup("/runs", &body);
    }

    #[test]
    fn pending_approval_is_listed_without_secrets() {
        let (_dir, paths) = fixture_paths("pages-approval");
        let directory = paths
            .workspaces_dir
            .join("research")
            .join(CHALLENGE_DIRECTORY);
        std::fs::create_dir_all(&directory).unwrap();
        let challenge = serde_json::json!({
            "schema": "zbrain.challenge/v3",
            "id": CHALLENGE,
            "workspace": "research",
            "operation": "approve",
            "claim_id": CLAIM_OK,
            "action_digest": "sha256:deadbeef",
            "token_sha256": "sha256:secrettoken",
            "expires_at": "2999-01-01T00:00:00Z",
            "token_expires_at": "2999-01-01T00:00:00Z",
            "grant_sig": "supersecretsignature",
            "granted": false,
            "consumed": false
        });
        std::fs::write(
            directory.join(format!("{CHALLENGE}.json")),
            serde_json::to_vec(&challenge).unwrap(),
        )
        .unwrap();
        let body = page(&paths, "/dashboard");
        assert!(body.contains("class=\"approval-item\""), "{body}");
        assert!(body.contains(&format!("approve · {CLAIM_OK}")), "{body}");
        assert!(
            body.contains(&format!("zbrain approval grant {CHALLENGE}")),
            "{body}"
        );
        assert!(
            body.contains(&format!("zbrain approval show {CHALLENGE}")),
            "{body}"
        );
        assert!(!body.contains("secrettoken"), "token digest leaked: {body}");
        assert!(!body.contains("supersecretsignature"), "grant_sig leaked");
        assert_clean_markup("/dashboard", &body);
    }

    #[test]
    fn rendering_writes_nothing_under_the_runtime_root() {
        let (dir, paths) = fixture_paths("pages-readonly");
        let source = dir.join("source.txt");
        std::fs::write(&source, "evidence body\n").unwrap();
        let evidence = add_evidence(&paths, &source, "file://source.txt", "text/plain");
        add_claim(
            &paths,
            CLAIM_OK,
            "Deploy window",
            "the deploy window is tuesday\n",
            vec![evidence.clone()],
        );
        add_claim(
            &paths,
            CLAIM_OTHER,
            "Rollback plan",
            "rollback is manual\n",
            Vec::new(),
        );
        let campaigns = paths
            .workspaces_dir
            .join("research")
            .join(CAMPAIGN_DIRECTORY);
        std::fs::create_dir_all(&campaigns).unwrap();
        let run_id = "cmp_dddddddddddddddddddddddddddddddd";
        std::fs::write(
            campaigns.join(format!("{run_id}.json")),
            format!(
                "{{\"schema\":\"{CAMPAIGN_SCHEMA_VERSION}\",\"run_id\":\"{run_id}\",\"phase\":\"finished\",\"created_at\":\"2026-08-01T09:00:00Z\",\"updated_at\":\"2026-08-01T09:10:00Z\",\"drafts\":[]}}"
            ),
        )
        .unwrap();

        let before = snapshot(&paths.runtime_dir);
        assert!(before.len() > 5, "fixture snapshot looks empty");
        for path in [
            "/".to_string(),
            "/dashboard".to_string(),
            "/claims".to_string(),
            "/graph".to_string(),
            "/runs".to_string(),
            format!("/evidence/{evidence}"),
        ] {
            let _ = page(&paths, &path);
        }
        let after = snapshot(&paths.runtime_dir);
        assert_eq!(before, after, "rendering modified the runtime root");
    }

    /// Every path under `root` with its length and mtime.
    fn snapshot(root: &Path) -> SnapshotMap<String, (u64, Option<std::time::SystemTime>)> {
        let mut out = SnapshotMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(directory) = stack.pop() {
            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(info) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                let key = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .to_string();
                if info.is_dir() {
                    out.insert(key, (0, info.modified().ok()));
                    stack.push(path);
                } else {
                    out.insert(key, (info.len(), info.modified().ok()));
                }
            }
        }
        out
    }

    #[test]
    fn graph_renders_deterministic_circle_layout() {
        let (dir, paths) = fixture_paths("pages-graph");
        let source = dir.join("source.txt");
        std::fs::write(&source, "graph evidence\n").unwrap();
        let evidence = add_evidence(&paths, &source, "file://source.txt", "text/plain");
        add_claim(
            &paths,
            CLAIM_OK,
            "Deploy window",
            "the deploy window is tuesday\n",
            vec![evidence.clone()],
        );
        add_linked_claim(&paths, CLAIM_OTHER, "Rollback plan", CLAIM_OK);
        let first = page(&paths, "/graph");
        let second = page(&paths, "/graph");
        assert_eq!(first, second, "graph layout must be deterministic");
        assert!(first.contains("viewBox=\"0 0 720 420\""), "{first}");
        assert!(first.contains("class=\"edge edge-support\""), "{first}");
        assert!(first.contains("class=\"edge edge-evidence\""), "{first}");
        assert!(first.contains("class=\"node node-claim\""), "{first}");
        assert!(first.contains("class=\"node node-evidence\""), "{first}");
        assert!(
            first.contains(&format!("href=\"/evidence/{evidence}\"")),
            "{first}"
        );
        assert!(first.contains("class=\"edges\""), "{first}");
        assert_clean_markup("/graph", &first);
    }

    #[test]
    fn termination_entries_appear_as_activity_rows() {
        let (_dir, paths) = fixture_paths("pages-activity");
        let root = paths.workspaces_dir.join("research");
        let set = crate::termination::set_path(&root);
        let line = format!(
            "{{\"workspace\":\"research\",\"id\":\"{CLAIM_OTHER}\",\"digest\":\"sha256:{}\",\"kind\":\"revoked\",\"at\":\"2026-08-02T10:00:00Z\",\"by\":\"owner\"}}\n",
            "ab".repeat(32)
        );
        std::fs::create_dir_all(set.parent().unwrap()).unwrap();
        // The termination set is a trust input: the directory must be 0700
        // and the file 0600, otherwise every read fails closed.
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(
                set.parent().unwrap(),
                std::fs::Permissions::from_mode(0o700),
            )
            .unwrap();
        }
        std::fs::write(&set, line).unwrap();
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&set, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let body = page(&paths, "/dashboard");
        assert!(
            body.contains("class=\"activity-kind\">revoke"),
            "termination row missing: {body}"
        );
        assert!(
            body.contains(&format!("<a href=\"/claims#{CLAIM_OTHER}\">")),
            "{body}"
        );
        assert!(body.matches("class=\"activity-row\"").count() <= ACTIVITY_LIMIT);
        assert_clean_markup("/dashboard", &body);
    }

    #[test]
    fn draft_claim_and_its_evidence_never_reach_the_pages() {
        let (dir, paths) = fixture_paths("pages-unreferenced");
        let source = dir.join("source.txt");
        std::fs::write(&source, "draft-only evidence\n").unwrap();
        let evidence = add_evidence(&paths, &source, "file://source.txt", "text/plain");
        add_unapproved_claim(&paths, CLAIM_HOSTILE, "Draft only", vec![evidence.clone()]);
        let body = page(&paths, "/claims");
        assert!(!body.contains(&evidence), "draft evidence leaked: {body}");
        assert!(!body.contains(CLAIM_HOSTILE), "draft claim leaked: {body}");
        assert!(body.contains("class=\"empty\""), "{body}");
        assert_eq!(
            route(&paths, &format!("/evidence/{evidence}"))
                .unwrap()
                .status,
            404,
            "draft evidence must not be reachable"
        );
    }
}
