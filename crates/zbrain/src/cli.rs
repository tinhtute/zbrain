//! cli.rs — manual arg parsing, dispatch, JSON/text output, and exit-code
//! semantics for every command.
//!
//! The parser is intentionally manual (no clap): the surface discipline (unknown-flag errors, `--flag value` shape, help
//! gating) is part of the user-visible contract.

use std::collections::HashMap;
use std::io::{Read, Write};

use serde::Serialize;

use crate::approval::{approval_show, run_grant, run_grant_batch};
use crate::claims::{self, Claim, ClaimStore};
use crate::clock::{rfc3339, Clock, SystemClock};
use crate::embedder::{rebuild_with_options, RebuildOptions};
use crate::evidence::EvidenceStore;
use crate::index::{approved_catalog, IndexStore, IndexSummary};
use crate::lifecycle::ClaimMutationOptions;
use crate::paths::Paths;
use crate::query::{trusted_query, TrustedQueryOptions};
use crate::setup::run_setup;
use crate::term::{ApprovalPrompt, StdinPrompt};
use crate::workspace::{create_workspace, marshal_current, resolve_current_workspace};

pub const VERSION: &str = "0.8.0";

/// CLI failure modes mirror Go's `commandExitError`: usage problems exit 2,
/// unknown commands/subcommands and runtime failures exit 1.
#[derive(Debug)]
pub enum CliError {
    Usage(String),
    Failure(String),
}

impl CliError {
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Usage(_) => 2,
            Self::Failure(_) => 1,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Usage(message) | Self::Failure(message) => message,
        }
    }

    fn usage(message: impl std::fmt::Display) -> Self {
        Self::Usage(message.to_string())
    }

    fn failure(message: impl std::fmt::Display) -> Self {
        Self::Failure(message.to_string())
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message())
    }
}

impl std::error::Error for CliError {}

/// Source of owner confirmation lines for the grant walk. The binary always
/// uses [`PromptSource::Stdin`] (TTY-gated like the Go oracle); tests inject
/// [`PromptSource::Scripted`] lines, or [`PromptSource::Live`] when the answer
/// depends on what the command just printed (key recovery).
#[derive(Default)]
pub enum PromptSource {
    #[default]
    Stdin,
    Scripted(Vec<String>),
    Live(Box<dyn FnMut() -> String>),
}

impl std::fmt::Debug for PromptSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stdin => formatter.write_str("Stdin"),
            Self::Scripted(lines) => formatter.debug_tuple("Scripted").field(lines).finish(),
            Self::Live(_) => formatter.write_str("Live"),
        }
    }
}

struct LivePrompt {
    answer: Box<dyn FnMut() -> String>,
}

impl ApprovalPrompt for LivePrompt {
    fn read_confirmation(&mut self) -> std::io::Result<String> {
        Ok((self.answer)())
    }
}

struct VecPrompt {
    lines: std::collections::VecDeque<String>,
}

impl ApprovalPrompt for VecPrompt {
    fn read_confirmation(&mut self) -> std::io::Result<String> {
        self.lines
            .pop_front()
            .ok_or_else(|| std::io::Error::other("approval grant requires the confirmation input"))
    }
}

pub struct App {
    pub stdout: Box<dyn std::io::Write>,
    pub stderr: Box<dyn std::io::Write>,
    pub stdin: Box<dyn std::io::Read>,
    pub paths: Paths,
    pub prompt: PromptSource,
    pub clock: std::sync::Arc<dyn Clock>,
}

#[derive(Clone)]
struct ArcClock(std::sync::Arc<dyn Clock>);

/// Writer-controlled text as a ceremony shows it: control, bidi and other
/// invisible characters (and `\` and `"`, so an escape or a closing quote
/// cannot be faked) are escaped and whitespace runs collapse to one space, so
/// a claim file cannot draw, reorder, wrap or erase lines the owner reviews.
fn shown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut after_space = false;
    for c in text.chars() {
        let invisible = matches!(
            c,
            '\\'
                | '"'
                | '\u{00ad}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{3164}'
                | '\u{ffa0}'
                | '\u{206a}'..='\u{206f}'
                | '\u{e0000}'..='\u{e007f}'
                    | '\u{061c}'
                    | '\u{180e}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{2069}'
                    | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
        );
        if c.is_control() || invisible {
            out.extend(c.escape_default());
            after_space = false;
        } else if c.is_whitespace() {
            // A run of spaces could push text onto a line of its own.
            if !after_space {
                out.push(' ');
            }
            after_space = true;
        } else {
            out.push(c);
            after_space = false;
        }
    }
    out
}

/// One workspace's seed ceremony outcome (`upgrade`, `key init`).
#[derive(Serialize)]
struct SeedReport {
    workspace: String,
    /// `seeded` or `already_seeded`.
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    terminations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    set_digest: Option<String>,
}

/// Claims `key init` signed in one workspace.
#[derive(Serialize)]
struct KeyInitWorkspace {
    workspace: String,
    #[serde(flatten)]
    report: crate::lifecycle::ResignReport,
}

impl Clock for ArcClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.0.now()
    }
}

impl App {
    pub fn run(&mut self, args: &[String]) -> Result<(), CliError> {
        if args.is_empty() {
            self.print_help();
            return Ok(());
        }
        match args[0].as_str() {
            "--help" | "-h" | "help" => {
                if args.len() != 1 {
                    return Err(CliError::usage("usage: zbrain --help"));
                }
                self.print_help();
                Ok(())
            }
            "--version" | "version" => {
                if help_requested(&args[1..]) {
                    self.print_version_help();
                    return Ok(());
                }
                if args.len() > 1 {
                    if args[1].starts_with('-') {
                        return Err(unknown_flag(&args[1]));
                    }
                    return Err(CliError::usage("version accepts no arguments"));
                }
                let _ = writeln!(self.stdout, "{VERSION}");
                Ok(())
            }
            "setup" => self.run_setup(&args[1..]),
            "workspace" => self.run_workspace(&args[1..]),
            "ontology" => self.run_ontology(&args[1..]),
            "evidence" => self.run_evidence(&args[1..]),
            "claim" => self.run_claim(&args[1..]),
            "upgrade" => self.run_upgrade(&args[1..]),
            "reindex" => self.run_reindex(&args[1..]),
            "ask" => self.run_ask(&args[1..]),
            "status" => self.run_status(&args[1..]),
            "doctor" => self.run_doctor(&args[1..]),
            "mcp" => self.run_mcp(&args[1..]),
            "view" => self.run_view(&args[1..]),
            "approval" => self.run_approval(&args[1..]),
            "key" => self.run_key(&args[1..]),
            other => {
                if other.starts_with('-') {
                    return Err(unknown_flag(other));
                }
                Err(CliError::failure(format!("unknown command: {other}")))
            }
        }
    }

    fn run_status(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            let _ = writeln!(self.stdout, "Usage: zbrain status [--workspace <name>]");
            return Ok(());
        }
        let parsed = parse_flags(args, &["workspace"])?;
        if !parsed.rest.is_empty() {
            return Err(CliError::usage("usage: zbrain status [--workspace <name>]"));
        }
        let workspace = self.resolve_workspace(parsed.single("workspace"))?;
        let idx = IndexStore::new(self.paths.clone());
        let mut summary = IndexSummary {
            workspace: workspace.clone(),
            ..IndexSummary::default()
        };
        match ClaimStore::new(self.paths.clone()).scan_workspace_trusted(&workspace) {
            Ok(scan) => {
                summary.approved = scan.claims.len() as i64;
                summary.invalid = scan.invalid.len() as i64;
                summary.invalid_count = scan.invalid.len() as i64;
                summary.invalid_claims = scan.invalid.iter().map(Into::into).collect();
                summary.catalog = Some(approved_catalog(&scan.claims));
            }
            Err(_) => {
                summary.catalog = None;
            }
        }
        summary.embedding = crate::embedder::EmbeddingStore::new(self.paths.clone())
            .summary(&workspace, summary.approved);
        if let Err(err) = idx.check_fresh(&workspace) {
            summary.rebuild_state = crate::index::REBUILD_STATUS_REJECTED.to_string();
            if summary.invalid == 0 {
                summary.invalid_claims = vec![crate::index::InvalidClaimSerde {
                    path: String::new(),
                    error: err.to_string(),
                }];
            }
        }
        #[derive(Serialize)]
        struct StatusOutput {
            schema_version: u32,
            #[serde(flatten)]
            summary: IndexSummary,
            gap_ledger_count: u64,
        }
        let gap_ledger_count =
            crate::coordination::gap_ledger_count(&self.paths, &workspace).unwrap_or(0);
        write_json(
            &mut self.stdout,
            &StatusOutput {
                schema_version: 2,
                summary,
                gap_ledger_count,
            },
        )
    }

    fn run_doctor(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            let _ = writeln!(
                self.stdout,
                "Usage: zbrain doctor [--workspace <name>] [--probe-embedder]"
            );
            return Ok(());
        }
        let mut probe = false;
        let mut filtered: Vec<String> = Vec::with_capacity(args.len());
        for arg in args {
            if arg == "--probe-embedder" {
                probe = true;
                continue;
            }
            filtered.push(arg.clone());
        }
        let parsed = parse_flags(&filtered, &["workspace"])?;
        if !parsed.rest.is_empty() {
            return Err(CliError::usage(
                "usage: zbrain doctor [--workspace <name>] [--probe-embedder]",
            ));
        }
        let workspace = self.resolve_workspace(parsed.single("workspace"))?;
        let mut findings: Vec<String> = Vec::new();
        let mut freshness_failed = false;
        // Some(other_invalid) when non-claim wiki Markdown blocks the index.
        let mut wiki_markdown: Option<i64> = None;
        // A live-head failure is named by the head checks below; it surfaces
        // here only when they found nothing to name.
        let mut termination_err: Option<String> = None;
        match IndexStore::new(self.paths.clone()).check_fresh(&workspace) {
            Ok(_) => {}
            Err(crate::index::IndexError::Termination(message)) => {
                termination_err = Some(message);
            }
            Err(err) => {
                if let crate::index::IndexError::WikiMarkdown { other_invalid, .. } = &err {
                    wiki_markdown = Some(*other_invalid);
                }
                findings.push(err.to_string());
                freshness_failed = true;
            }
        }
        let structural = crate::lint::structural_findings(&self.paths, &workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        findings.extend(structural.iter().cloned());
        match EvidenceStore::new(self.paths.clone()).check_drift(&workspace) {
            Err(err) => findings.push(format!("evidence drift check error: {err}")),
            Ok(report) => {
                for finding in &report.findings {
                    if finding.status == crate::evidence::EvidenceDriftStatus::Unchanged {
                        continue;
                    }
                    findings.push(format!(
                        "evidence {} drift: {}; {}",
                        finding.id,
                        drift_status_str(finding.status),
                        finding.recovery_action
                    ));
                }
            }
        }
        let mut head_findings = false;
        let mut head_blocks = false;
        let mut key_unavailable = false;
        match crate::signing::KeyStore::open(&self.paths) {
            Err(err) => {
                key_unavailable = true;
                findings.push(format!("approval signing key unavailable: {err}"));
            }
            Ok(keys) => {
                let before = findings.len();
                head_blocks = self.termination_findings(&keys, &workspace, &mut findings);
                head_findings = findings.len() > before;
                let (upgradable, unsigned) = ClaimStore::new(self.paths.clone())
                    .unsigned_approved_claims(&workspace)
                    .map_err(|err| CliError::failure(err.to_string()))?;
                if !upgradable.is_empty() {
                    findings.push(format!(
                        "{} approved claims carry a pre-release v1 signature; run `zbrain upgrade --workspace {}`",
                        upgradable.len(),
                        workspace
                    ));
                }
                if !unsigned.is_empty() {
                    findings.push(format!(
                        "{} approved claims have no valid owner signature and stay untrusted; supersede or revoke them through the owner ceremony: {}",
                        unsigned.len(),
                        unsigned.join(", ")
                    ));
                }
            }
        }
        if let Some(message) = termination_err {
            // The key and head findings already name the cause.
            if !head_findings && !key_unavailable {
                findings.push(message);
                freshness_failed = true;
            }
        }
        if probe {
            let emb_store = crate::embedder::EmbeddingStore::new(self.paths.clone());
            match emb_store.count(&workspace) {
                Err(err) => findings.push(format!("embedder probe error: {err}")),
                Ok(0) => findings.push(
                    "embedder probe unavailable: no embeddings found; run zbrain reindex --embed"
                        .to_string(),
                ),
                Ok(_) => {}
            }
        }
        let status = if findings.is_empty() {
            "healthy"
        } else {
            "degraded"
        };
        // An unusable key, then a head finding that blocks reindex, is named
        // before any reindex advice.
        let mut next_action = "zbrain reindex";
        if key_unavailable {
            next_action = "fix the approval signing key finding, then zbrain reindex";
        } else if head_blocks {
            next_action = "review termination head findings";
        } else if let Some(other_invalid) = wiki_markdown {
            next_action = if other_invalid == 0 {
                "move non-claim files out of wiki/, then zbrain reindex"
            } else {
                "move non-claim files out of wiki/, fix the other invalid trust inputs zbrain reindex lists, then zbrain reindex"
            };
        } else if !freshness_failed && head_findings {
            next_action = "review termination head findings";
        } else if !freshness_failed && !structural.is_empty() {
            next_action = "review structural findings";
        }
        #[derive(Serialize)]
        struct DoctorOutput<'a> {
            schema_version: u32,
            workspace: &'a str,
            status: &'a str,
            findings: &'a [String],
            next_action: &'a str,
        }
        write_json(
            &mut self.stdout,
            &DoctorOutput {
                schema_version: 2,
                workspace: &workspace,
                status,
                findings: &findings,
                next_action,
            },
        )?;
        if !findings.is_empty() {
            return Err(CliError::usage("doctor found domain findings"));
        }
        Ok(())
    }

    /// Doctor checks of the workspace's signed termination head: each failure
    /// case is named, and every approved claim whose id the verified set
    /// already terminates gets the revoke command that finishes it.
    ///
    /// Returns true when a finding blocks `reindex`; an unseeded workspace
    /// with no set (NG6) is named but does not block it.
    fn termination_findings(
        &self,
        keys: &crate::signing::KeyStore,
        workspace: &str,
        findings: &mut Vec<String>,
    ) -> bool {
        let root = match crate::boundary::validate_workspace(&self.paths, workspace) {
            Ok(root) => root,
            Err(err) => {
                findings.push(format!("termination head: {err}"));
                return true;
            }
        };
        let set =
            match crate::termination::diagnose(keys, &self.paths.runtime_dir, workspace, &root) {
                Ok(set) => set,
                Err(finding) => {
                    findings.push(finding.to_string());
                    let set_present =
                        std::fs::symlink_metadata(crate::termination::set_path(&root)).is_ok();
                    return set_present
                        || !matches!(finding, crate::termination::HeadFinding::Unseeded(_));
                }
            };
        if set.entries().is_empty() {
            return false;
        }
        let scan = match ClaimStore::new(self.paths.clone()).scan_workspace(workspace) {
            Ok(scan) => scan,
            Err(err) => {
                findings.push(format!("termination head: claim scan failed: {err}"));
                return true;
            }
        };
        let mut blocks = false;
        for claim in &scan.claims {
            if claim.status != claims::CLAIM_STATUS_APPROVED {
                continue;
            }
            if let Some(entry) = set.get(&claim.id) {
                blocks = true;
                findings.push(format!(
                    "claim {} is approved on disk but the signed termination set {} it at {}; \
                     it is never trusted. Finish it: zbrain claim revoke --workspace {workspace} {} \
                     --reason 'terminated in the signed set'",
                    claim.id, entry.kind, entry.at, claim.id
                ));
            }
        }
        blocks
    }

    fn run_mcp(&mut self, args: &[String]) -> Result<(), CliError> {
        if args.is_empty() {
            return Err(CliError::usage("mcp requires a subcommand: serve"));
        }
        if help_requested(args) {
            self.print_mcp_help();
            return Ok(());
        }
        if args[0].starts_with('-') {
            return Err(unknown_flag(&args[0]));
        }
        if args[0] != "serve" {
            return Err(CliError::usage("mcp requires subcommand: serve"));
        }
        if help_requested(&args[1..]) {
            self.print_mcp_serve_help();
            return Ok(());
        }
        let parsed = parse_flags(&args[1..], NO_FLAGS)?;
        if !parsed.rest.is_empty() {
            return Err(CliError::usage("usage: zbrain mcp serve"));
        }
        let stderr = crate::mcp::SafeStderr::new(Box::new(StderrWriter));
        crate::mcp::serve(crate::mcp::McpOptions {
            version: VERSION.to_string(),
            stderr,
            paths: Some(self.paths.clone()),
            clock: Some(Box::new(ArcClock(self.clock.clone())) as Box<dyn Clock>),
        })
        .map_err(|err| CliError::failure(err.to_string()))
    }

    fn run_view(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_view_help();
            return Ok(());
        }
        let parsed = parse_flags(args, &["workspace"])?;
        if !parsed.rest.is_empty() {
            return Err(CliError::usage(
                "usage: zbrain view [--workspace <name>]...",
            ));
        }
        let mut server = crate::view::Server::with_workspaces(
            self.paths.clone(),
            &parsed.all("workspace"),
            std::sync::Arc::clone(&self.clock),
        )
        .map_err(|err| CliError::failure(err.to_string()))?;
        let url = server
            .listen()
            .map_err(|err| CliError::failure(err.to_string()))?;
        let _ = writeln!(self.stdout, "viewer: {url}");
        let _ = self.stdout.flush();
        server
            .serve()
            .map_err(|err| CliError::failure(err.to_string()))
    }

    fn run_approval(&mut self, args: &[String]) -> Result<(), CliError> {
        if args.is_empty() {
            return Err(CliError::usage(
                "approval requires a subcommand: show or grant",
            ));
        }
        if help_requested(args) {
            self.print_approval_help();
            return Ok(());
        }
        if args[0].starts_with('-') {
            return Err(unknown_flag(&args[0]));
        }
        match args[0].as_str() {
            "show" => self.run_approval_show(&args[1..]),
            "grant" => self.run_approval_grant(&args[1..]),
            other => Err(CliError::failure(format!(
                "unknown approval subcommand: {other}"
            ))),
        }
    }

    fn run_approval_show(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_approval_show_help();
            return Ok(());
        }
        let parsed = parse_flags(args, NO_FLAGS)?;
        if parsed.rest.len() != 1 {
            return Err(CliError::usage(
                "usage: zbrain approval show <challenge-id>",
            ));
        }
        let (challenge, workspace) = self.find_challenge(&parsed.rest[0])?;
        write_json(&mut self.stdout, &approval_show(&challenge, &workspace))
    }

    fn run_approval_grant(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_approval_grant_help();
            return Ok(());
        }
        let parsed = parse_flags(args, NO_FLAGS)?;
        if parsed.rest.len() != 1 {
            return Err(CliError::usage(
                "usage: zbrain approval grant <challenge-id>",
            ));
        }
        let (challenge, workspace) = self.find_challenge(&parsed.rest[0])?;
        let store =
            crate::approval::ChallengeStore::with_clock(self.paths.clone(), self.clock.clone());
        if !challenge.items.is_empty() {
            let mut prompt = self.make_prompt()?;
            let output = run_grant_batch(
                &store,
                &challenge,
                &workspace,
                &mut self.stderr,
                &mut *prompt,
            )
            .map_err(|err| CliError::failure(err.to_string()))?;
            return write_json(&mut self.stdout, &output);
        }
        let mut prompt = self.make_prompt()?;
        let output = run_grant(
            &store,
            &challenge,
            &workspace,
            &mut self.stderr,
            &mut *prompt,
        )
        .map_err(|err| CliError::failure(err.to_string()))?;
        write_json(&mut self.stdout, &output)
    }

    fn make_prompt(&mut self) -> Result<Box<dyn ApprovalPrompt>, CliError> {
        match std::mem::replace(&mut self.prompt, PromptSource::Stdin) {
            PromptSource::Stdin => {
                self.prompt = PromptSource::Stdin;
                StdinPrompt::new()
                    .map(|prompt| Box::new(prompt) as Box<dyn ApprovalPrompt>)
                    .map_err(|err| CliError::failure(err.to_string()))
            }
            PromptSource::Scripted(lines) => Ok(Box::new(VecPrompt {
                lines: lines.into_iter().collect(),
            })),
            PromptSource::Live(answer) => Ok(Box::new(LivePrompt { answer })),
        }
    }

    fn find_challenge(
        &self,
        challenge_id: &str,
    ) -> Result<(crate::approval::Challenge, String), CliError> {
        let store =
            crate::approval::ChallengeStore::with_clock(self.paths.clone(), self.clock.clone());
        if let Ok(current) = resolve_current_workspace(&self.paths) {
            if let Ok(challenge) = store.read(&current.workspace, challenge_id) {
                return Ok((challenge, current.workspace));
            }
        }
        store
            .find_challenge(challenge_id)
            .map_err(|err| CliError::failure(err.to_string()))
    }

    fn run_setup(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_setup_help();
            return Ok(());
        }
        let parsed = parse_flags(args, NO_FLAGS)?;
        if !parsed.rest.is_empty() {
            return Err(CliError::usage("setup accepts no arguments"));
        }
        let summary = run_setup(&self.paths).map_err(|err| CliError::failure(err.to_string()))?;
        let _ = writeln!(
            self.stdout,
            "zbrain setup complete\nruntime: {}\nconfig_created: {}\nassets_copied: {}\nassets_skipped: {}",
            self.paths.runtime_dir.display(),
            summary.config_created,
            summary.assets_copied,
            summary.assets_skipped
        );
        Ok(())
    }

    fn run_ask(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_ask_help();
            return Ok(());
        }
        let mut embed = false;
        let mut ontology = false;
        let mut filtered: Vec<String> = Vec::with_capacity(args.len());
        for arg in args {
            if arg == "--embed" {
                embed = true;
                continue;
            }
            if arg == "--ontology" {
                ontology = true;
                continue;
            }
            filtered.push(arg.clone());
        }
        let parsed = parse_ask_flags(&filtered)?;
        if parsed.rest.is_empty() {
            return Err(CliError::usage("usage: zbrain ask [--workspace <name>] [--include <name>]... [--embed] [--ontology] [--after <time>] [--before <time>] [--as-of <time>] <query>"));
        }
        let response = trusted_query(
            &self.paths,
            TrustedQueryOptions {
                workspace: parsed.workspace,
                includes: parsed.includes,
                query: parsed.rest.join(" "),
                limit: 10,
                embedding: embed,
                ontology,
                after: parsed.after,
                before: parsed.before,
                as_of: parsed.as_of,
            },
        )
        .map_err(|err| CliError::failure(err.to_string()))?;
        write_json(&mut self.stdout, &response)
    }

    fn run_reindex(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_reindex_help();
            return Ok(());
        }
        let mut embed = false;
        let mut filtered: Vec<String> = Vec::with_capacity(args.len());
        for arg in args {
            if arg == "--embed" {
                embed = true;
                continue;
            }
            filtered.push(arg.clone());
        }
        let parsed = parse_flags(&filtered, &["workspace"])?;
        if !parsed.rest.is_empty() {
            return Err(CliError::usage(
                "usage: zbrain reindex [--workspace <name>] [--embed]",
            ));
        }
        let workspace = self.resolve_workspace(parsed.single("workspace"))?;
        let summary =
            rebuild_with_options(&self.paths, &workspace, RebuildOptions { embedding: embed })
                .map_err(|err| CliError::failure(err.to_string()))?;
        #[derive(Serialize)]
        struct ReindexOutput {
            schema_version: u32,
            #[serde(flatten)]
            summary: IndexSummary,
        }
        write_json(
            &mut self.stdout,
            &ReindexOutput {
                schema_version: 1,
                summary,
            },
        )
    }

    fn run_evidence(&mut self, args: &[String]) -> Result<(), CliError> {
        if args.is_empty() {
            return Err(CliError::usage(
                "evidence requires a subcommand: add or check",
            ));
        }
        if help_requested(args) {
            self.print_evidence_help();
            return Ok(());
        }
        if args[0].starts_with('-') {
            return Err(unknown_flag(&args[0]));
        }
        match args[0].as_str() {
            "add" => self.run_evidence_add(&args[1..]),
            "check" => self.run_evidence_check(&args[1..]),
            _ => Err(CliError::usage(
                "evidence requires a subcommand: add or check",
            )),
        }
    }

    fn run_evidence_add(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_evidence_add_help();
            return Ok(());
        }
        let parsed = parse_flags(args, &["file", "origin", "media-type", "workspace"])?;
        if !parsed.rest.is_empty() {
            return Err(CliError::usage("usage: zbrain evidence add --file <path> --origin <uri-or-path> [--media-type <type>] [--workspace <name>]"));
        }
        let file = parsed.single("file");
        let origin = parsed.single("origin");
        if file.is_empty() || origin.is_empty() {
            return Err(CliError::usage("evidence add requires --file and --origin"));
        }
        let workspace = self.resolve_workspace(parsed.single("workspace"))?;
        let evidence = EvidenceStore::new(self.paths.clone())
            .add_file(
                &workspace,
                std::path::Path::new(&file),
                &origin,
                parsed.single("media-type").as_str(),
                &self.clock,
            )
            .map_err(|err| CliError::failure(err.to_string()))?;
        #[derive(Serialize)]
        struct EvidenceAddOutput<'a> {
            schema_version: u32,
            workspace: &'a str,
            id: &'a str,
            origin: &'a str,
            captured_at: &'a str,
            media_type: &'a str,
            byte_length: i64,
            sha256: &'a str,
            deduped: bool,
        }
        write_json(
            &mut self.stdout,
            &EvidenceAddOutput {
                schema_version: 1,
                workspace: &workspace,
                id: &evidence.id,
                origin: &evidence.origin,
                captured_at: &evidence.captured_at,
                media_type: &evidence.media_type,
                byte_length: evidence.byte_length,
                sha256: &evidence.sha256,
                deduped: evidence.deduped,
            },
        )
    }

    fn run_evidence_check(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_evidence_check_help();
            return Ok(());
        }
        let parsed = parse_flags(args, &["workspace"])?;
        if !parsed.rest.is_empty() {
            return Err(CliError::usage(
                "usage: zbrain evidence check [--workspace <name>]",
            ));
        }
        let workspace = self.resolve_workspace(parsed.single("workspace"))?;
        let report = EvidenceStore::new(self.paths.clone())
            .check_drift(&workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        #[derive(Serialize)]
        struct EvidenceCheckOutput<'a> {
            schema_version: u32,
            workspace: &'a str,
            findings: &'a [crate::evidence::EvidenceDriftFinding],
        }
        write_json(
            &mut self.stdout,
            &EvidenceCheckOutput {
                schema_version: 1,
                workspace: &workspace,
                findings: &report.findings,
            },
        )
    }

    fn run_claim(&mut self, args: &[String]) -> Result<(), CliError> {
        if args.is_empty() {
            return Err(CliError::usage(
                "claim requires a subcommand: draft, approve, supersede, or revoke",
            ));
        }
        if help_requested(args) {
            self.print_claim_help();
            return Ok(());
        }
        if args[0].starts_with('-') {
            return Err(unknown_flag(&args[0]));
        }
        match args[0].as_str() {
            "draft" => self.run_claim_draft(&args[1..]),
            "approve" => self.run_claim_approve(&args[1..]),
            "supersede" => self.run_claim_supersede(&args[1..]),
            "revoke" => self.run_claim_revoke(&args[1..]),
            other => Err(CliError::failure(format!(
                "unknown claim subcommand: {other}"
            ))),
        }
    }

    fn run_claim_draft(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_claim_draft_help();
            return Ok(());
        }
        let parsed = parse_flags(
            args,
            &[
                "tier",
                "title",
                "basis",
                "evidence",
                "support",
                "conflicts-with",
                "workspace",
            ],
        )?;
        if !parsed.rest.is_empty() {
            return Err(CliError::usage("usage: zbrain claim draft --tier <tier> --title <title> --basis <owner|evidence|derived> [--evidence <id>]... [--support <id>]... [--conflicts-with <id>]... [--workspace <name>]"));
        }
        let workspace = self.resolve_workspace(parsed.single("workspace"))?;
        let mut body = String::new();
        self.stdin
            .read_to_string(&mut body)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let id = claims::new_claim_id().map_err(|err| CliError::failure(err.to_string()))?;
        let claim = Claim {
            claim_type: claims::OKF_CLAIM_TYPE.to_string(),
            id,
            tier: parsed.single("tier"),
            status: claims::CLAIM_STATUS_DRAFT.to_string(),
            title: parsed.single("title"),
            basis: parsed.single("basis"),
            created_at: rfc3339(self.clock.now()),
            created_by: "owner".to_string(),
            evidence_ids: parsed.all("evidence"),
            supporting_claim_ids: parsed.all("support"),
            conflicts_with: parsed.all("conflicts-with"),
            body,
            ..Claim::default()
        };
        IndexStore::new(self.paths.clone())
            .mark_dirty(&workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let created = ClaimStore::new(self.paths.clone())
            .write_draft(&workspace, claim)
            .map_err(|err| CliError::failure(err.to_string()))?;
        self.write_claim_mutation(&workspace, &created)
    }

    fn run_claim_approve(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_claim_approve_help();
            return Ok(());
        }
        let parsed = parse_flags(args, &["workspace"])?;
        if parsed.rest.len() != 1 {
            return Err(CliError::usage(
                "usage: zbrain claim approve <id> [--workspace <name>]",
            ));
        }
        let workspace = self.resolve_workspace(parsed.single("workspace"))?;
        // The owner ceremony is the only approval path: refuse a piped caller
        // before reading the claim, so a script learns nothing and mutates
        // nothing.
        let mut prompt = self.make_prompt()?;
        // Fail before a challenge is prepared when the owner key is missing or
        // invalid: nothing is mutated and no token is issued.
        crate::signing::KeyStore::open(&self.paths)
            .map_err(|err| CliError::failure(format!("approval signing key unavailable: {err}")))?;
        let store = ClaimStore::with_clock(self.paths.clone(), self.clock.clone());
        let prepare = store
            .approve_challenge_prepare(&workspace, &parsed.rest[0])
            .map_err(|err| CliError::failure(err.to_string()))?;
        // A supersede terminates claims: check the owner key and the
        // termination head before a challenge is written or the index is
        // marked dirty, so a refusal leaves every file unchanged.
        if !prepare.superseded_ids.is_empty() {
            store
                .check_termination_ready(&workspace)
                .map_err(|err| CliError::failure(err.to_string()))?;
        }
        let prepared = store
            .prepare_challenge(&workspace, prepare)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let challenges =
            crate::approval::ChallengeStore::with_clock(self.paths.clone(), self.clock.clone());
        let granted = run_grant(
            &challenges,
            &prepared.challenge,
            &workspace,
            &mut self.stderr,
            &mut *prompt,
        )
        .map_err(|err| CliError::failure(err.to_string()))?;
        let token = granted.token;
        IndexStore::new(self.paths.clone())
            .mark_dirty(&workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let claim = store
            .apply_challenge(
                &workspace,
                &prepared.challenge.id,
                &token,
                ClaimMutationOptions::default(),
            )
            .map_err(|err| CliError::failure(err.to_string()))?;
        self.write_claim_mutation(&workspace, &claim)
    }

    /// `zbrain upgrade`: bring a workspace to the current trust format in
    /// order. (1) OKF migration of legacy claim files. (2) When the owner key
    /// exists, the v1 -> v2 re-sign batch over claims whose v1 owner signature
    /// verifies, in one TTY ceremony. (3) List every approved claim that still
    /// has no valid signature, with the commands that retire it. It never
    /// signs a legacy claim; ADR 0002 keeps that to `key init`. Each step is
    /// re-detected on the next run, so an aborted ceremony leaves a re-runnable
    /// state and a second run with nothing to do writes nothing.
    fn run_upgrade(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_upgrade_help();
            return Ok(());
        }
        let parsed = parse_flags(args, &["workspace"])?;
        if !parsed.rest.is_empty() {
            return Err(CliError::usage(
                "usage: zbrain upgrade [--workspace <name>]",
            ));
        }
        let workspace = self.resolve_workspace(parsed.single("workspace"))?;
        let store = ClaimStore::with_clock(self.paths.clone(), self.clock.clone());
        let migration = store
            .migrate_okf(&workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        // Before `key init` every approved claim is legacy and `key init`
        // signs it; nothing here may. A key path that exists must open, so a
        // symlinked or loose key fails closed instead of skipping the step.
        let owner_key = std::fs::symlink_metadata(&self.paths.key_dir).is_ok();
        let mut resign = None;
        let mut unsigned = None;
        let mut seed = None;
        let mut prompt: Option<Box<dyn ApprovalPrompt>> = None;
        if owner_key {
            crate::signing::KeyStore::open(&self.paths).map_err(|err| {
                CliError::failure(format!("approval signing key unavailable: {err}"))
            })?;
            let candidates = store
                .resign_candidates(&workspace)
                .map_err(|err| CliError::failure(err.to_string()))?;
            let targets = if candidates.is_empty() {
                Vec::new()
            } else {
                let prompt = self.prompt_slot(&mut prompt)?;
                self.confirm_signing_batch(prompt, &workspace, "resign", &candidates, &[])?
            };
            let report = store
                .resign_approved(&workspace, &targets, &[])
                .map_err(|err| CliError::failure(err.to_string()))?;
            if !report.signed.is_empty() {
                IndexStore::new(self.paths.clone())
                    .mark_dirty(&workspace)
                    .map_err(|err| CliError::failure(err.to_string()))?;
            }
            resign = Some(report);
            unsigned = Some(
                store
                    .unsigned_approved_details(&workspace)
                    .map_err(|err| CliError::failure(err.to_string()))?
                    .into_iter()
                    .map(|claim| UnsignedClaimEntry::new(&workspace, claim))
                    .collect(),
            );
            // After the re-sign: a successor signed just now counts toward
            // the seed's supersedes entries.
            seed = Some(self.seed_ceremony(&mut prompt, &workspace)?);
        }
        let mut index_fresh = true;
        let mut index_fresh_error = String::new();
        if let Err(err) = IndexStore::new(self.paths.clone()).check_fresh(&workspace) {
            index_fresh = false;
            index_fresh_error = err.to_string();
        }
        #[derive(Serialize)]
        struct UpgradeOutput {
            schema_version: u32,
            workspace: String,
            owner_key: bool,
            migration: crate::lifecycle::ClaimMigrationSummary,
            #[serde(skip_serializing_if = "Option::is_none")]
            resign: Option<crate::lifecycle::ResignReport>,
            /// Absent before `key init`: every approved claim is still
            /// legacy then, and `key init` is what signs it.
            #[serde(skip_serializing_if = "Option::is_none")]
            unsigned: Option<Vec<UnsignedClaimEntry>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            seed: Option<SeedReport>,
            #[serde(skip_serializing_if = "Option::is_none")]
            note: Option<&'static str>,
            index_fresh: bool,
            #[serde(skip_serializing_if = "String::is_empty")]
            index_fresh_error: String,
        }
        write_json(
            &mut self.stdout,
            &UpgradeOutput {
                schema_version: 1,
                workspace,
                owner_key,
                migration,
                resign,
                unsigned,
                seed,
                note: (!owner_key).then_some(
                    "no owner key yet: run `zbrain key init` to sign approved claims; \
                     re-sign and the unsigned list run once the key exists",
                ),
                index_fresh,
                index_fresh_error,
            },
        )
    }

    /// One prompt per command, opened on first use and shared by every
    /// ceremony in it.
    fn prompt_slot<'a>(
        &mut self,
        slot: &'a mut Option<Box<dyn ApprovalPrompt>>,
    ) -> Result<&'a mut dyn ApprovalPrompt, CliError> {
        if slot.is_none() {
            *slot = Some(self.make_prompt()?);
        }
        Ok(slot.as_deref_mut().expect("prompt opened above"))
    }

    /// The seed ceremony shared by `upgrade` and `key init` (R5): a workspace
    /// whose head verifies is skipped with no prompt; otherwise list every
    /// entry, print the set digest the first head will sign, require its last
    /// 16 hex characters, then write the set and sign the head. An empty set
    /// is confirmed too: only `workspace create` writes an empty head unseen.
    fn seed_ceremony(
        &mut self,
        slot: &mut Option<Box<dyn ApprovalPrompt>>,
        workspace: &str,
    ) -> Result<SeedReport, CliError> {
        let store = ClaimStore::with_clock(self.paths.clone(), self.clock.clone());
        let plan = match store
            .seed_check(workspace)
            .map_err(|err| CliError::failure(err.to_string()))?
        {
            crate::lifecycle::SeedCheck::AlreadySeeded => {
                return Ok(SeedReport {
                    workspace: workspace.to_string(),
                    status: "already_seeded",
                    terminations: None,
                    set_digest: None,
                })
            }
            crate::lifecycle::SeedCheck::Ready(plan) => plan,
        };
        let _ = writeln!(
            self.stderr,
            "seed the termination set of workspace {workspace}: confirm only if every claim \
             below was revoked or superseded and no other was"
        );
        for entry in &plan.entries {
            let clamped = plan
                .clamped
                .get(&entry.id)
                .map(|forged| format!(" (clamped from {})", shown(forged)))
                .unwrap_or_default();
            let _ = writeln!(
                self.stderr,
                "terminated {} {} at {}{clamped} by \"{}\"",
                shown(&entry.id),
                shown(&entry.kind),
                shown(&entry.at),
                shown(&entry.by)
            );
        }
        let _ = writeln!(self.stderr, "terminations: {}", plan.entries.len());
        let _ = writeln!(self.stderr, "set digest: {}", plan.set_digest);
        let _ = write!(
            self.stderr,
            "confirm the last 16 hex characters of the set digest: "
        );
        let _ = self.stderr.flush();
        let confirm = self
            .prompt_slot(slot)?
            .read_confirmation()
            .map_err(|err| CliError::failure(err.to_string()))?;
        let suffix = &plan.set_digest[plan.set_digest.len().saturating_sub(16)..];
        if confirm.trim() != suffix {
            return Err(CliError::failure(format!(
                "seed of workspace {workspace} denied: digest suffix mismatch; nothing was written"
            )));
        }
        let _ = writeln!(self.stderr);
        let outcome = store
            .commit_seed(&plan)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let status = match outcome {
            crate::termination::SeedOutcome::Seeded => {
                IndexStore::new(self.paths.clone())
                    .mark_dirty(workspace)
                    .map_err(|err| CliError::failure(err.to_string()))?;
                "seeded"
            }
            crate::termination::SeedOutcome::AlreadySeeded => "already_seeded",
        };
        Ok(SeedReport {
            workspace: workspace.to_string(),
            status,
            terminations: Some(plan.entries.len()),
            set_digest: Some(plan.set_digest),
        })
    }

    /// The batch signing ceremony shared by `upgrade` and `key init`:
    /// list each claim, print the batch action digest bound to the workspace,
    /// and require its last 16 hex characters. Returns the confirmed targets.
    fn confirm_signing_batch(
        &mut self,
        prompt: &mut dyn ApprovalPrompt,
        workspace: &str,
        operation: &str,
        candidates: &[crate::lifecycle::ResignCandidate],
        excludes: &[String],
    ) -> Result<Vec<crate::lifecycle::ResignTarget>, CliError> {
        let to_sign: Vec<&crate::lifecycle::ResignCandidate> = candidates
            .iter()
            .filter(|candidate| !excludes.contains(&candidate.id))
            .collect();
        if to_sign.is_empty() {
            return Err(CliError::failure(format!(
                "every approved claim in workspace {workspace} is excluded; nothing to sign"
            )));
        }
        let _ = writeln!(self.stderr, "workspace: {workspace}");
        for candidate in candidates {
            let marker = if excludes.contains(&candidate.id) {
                "excluded"
            } else {
                "sign"
            };
            let _ = writeln!(
                self.stderr,
                "{marker} {} \"{}\" approved {} {}",
                shown(&candidate.id),
                shown(&candidate.title),
                shown(&candidate.verified_at),
                shown(&candidate.digest)
            );
        }
        let items: Vec<crate::approval::ChallengeItem> = to_sign
            .iter()
            .map(|candidate| crate::approval::ChallengeItem {
                claim_id: candidate.id.clone(),
                canonical_draft_digest: candidate.digest.clone(),
            })
            .collect();
        // The confirmed (id, digest, at, by) tuples are the whole mandate: a
        // claim written or changed while the prompt waits is skipped.
        let targets: Vec<crate::lifecycle::ResignTarget> = to_sign
            .iter()
            .map(|candidate| crate::lifecycle::ResignTarget {
                id: candidate.id.clone(),
                digest: candidate.digest.clone(),
                verified_at: candidate.verified_at.clone(),
                verified_by: candidate.verified_by.clone(),
            })
            .collect();
        let action_digest =
            crate::approval::compute_challenge_action_digest(&crate::approval::ChallengePrepare {
                workspace: workspace.to_string(),
                operation: operation.to_string(),
                items,
                ..crate::approval::ChallengePrepare::default()
            });
        let _ = writeln!(self.stderr, "action digest: {action_digest}");
        let _ = write!(
            self.stderr,
            "confirm the last 16 hex characters of the action digest: "
        );
        let _ = self.stderr.flush();
        let confirm = prompt
            .read_confirmation()
            .map_err(|err| CliError::failure(err.to_string()))?;
        if confirm.trim() != crate::approval::action_digest_suffix(&action_digest) {
            return Err(CliError::failure(format!(
                "{operation} denied: digest suffix mismatch"
            )));
        }
        let _ = writeln!(self.stderr);
        Ok(targets)
    }

    fn run_key(&mut self, args: &[String]) -> Result<(), CliError> {
        if args.is_empty() {
            return Err(CliError::usage("key requires a subcommand: init"));
        }
        if help_requested(args) {
            self.print_key_help();
            return Ok(());
        }
        if args[0].starts_with('-') {
            return Err(unknown_flag(&args[0]));
        }
        match args[0].as_str() {
            "init" => self.run_key_init(&args[1..]),
            other => Err(CliError::failure(format!(
                "unknown key subcommand: {other}"
            ))),
        }
    }

    fn run_key_init(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_key_init_help();
            return Ok(());
        }
        let recover = args.iter().any(|arg| arg == "--recover");
        let rest: Vec<String> = args
            .iter()
            .filter(|arg| arg.as_str() != "--recover")
            .cloned()
            .collect();
        let parsed = parse_flags(&rest, &["exclude"])?;
        if !parsed.rest.is_empty() {
            return Err(CliError::usage(
                "usage: zbrain key init [--exclude <id>]... | zbrain key init --recover",
            ));
        }
        let excludes = parsed.all("exclude");
        if recover {
            if !excludes.is_empty() {
                return Err(CliError::usage("--recover does not take --exclude"));
            }
            return self.run_key_recover();
        }
        // Design D (ADR 0002): the key is generated in memory, the owner
        // confirms every existing approved claim per workspace, the claims
        // are signed, and the anchor is committed last.
        let plan = crate::signing::KeyStore::plan_init(&self.paths, self.clock.now())
            .map_err(|err| CliError::failure(err.to_string()))?;
        let store = ClaimStore::with_clock(self.paths.clone(), self.clock.clone());
        let mut batches = Vec::new();
        for workspace in store
            .workspace_names()
            .map_err(|err| CliError::failure(err.to_string()))?
        {
            let candidates = store
                .key_init_candidates(&workspace)
                .map_err(|err| CliError::failure(err.to_string()))?;
            if !candidates.is_empty() {
                batches.push((workspace, candidates));
            }
        }
        if let Some(unknown) = excludes.iter().find(|id| {
            !batches
                .iter()
                .any(|(_, candidates)| candidates.iter().any(|candidate| &candidate.id == *id))
        }) {
            return Err(CliError::failure(format!(
                "--exclude {unknown}: no approved claim with this id"
            )));
        }
        let workspaces = store
            .workspace_names()
            .map_err(|err| CliError::failure(err.to_string()))?;
        let mut signed = Vec::new();
        // Every existing workspace gets a seed ceremony after the key
        // commits, so the prompt opens before anything is written.
        let mut prompt: Option<Box<dyn ApprovalPrompt>> = None;
        if !batches.is_empty() || !workspaces.is_empty() {
            self.prompt_slot(&mut prompt)?;
        }
        if !batches.is_empty() {
            let _ = writeln!(
                self.stderr,
                "key init signs the approved claims below with new key {}; \
                 confirm only claims you approved",
                plan.key_id()
            );
            let mut confirmed = Vec::new();
            for (workspace, candidates) in &batches {
                let workspace_excludes: Vec<String> = excludes
                    .iter()
                    .filter(|id| candidates.iter().any(|candidate| &candidate.id == *id))
                    .cloned()
                    .collect();
                if workspace_excludes.len() == candidates.len() {
                    continue;
                }
                let confirm = self.prompt_slot(&mut prompt)?;
                let targets = self.confirm_signing_batch(
                    confirm,
                    workspace,
                    "key-init",
                    candidates,
                    &workspace_excludes,
                )?;
                confirmed.push((workspace.clone(), targets, workspace_excludes));
            }
            for (workspace, targets, workspace_excludes) in confirmed {
                let report = store
                    .sign_at_key_init(&workspace, &targets, &workspace_excludes, &plan)
                    .map_err(|err| CliError::failure(err.to_string()))?;
                IndexStore::new(self.paths.clone())
                    .mark_dirty(&workspace)
                    .map_err(|err| CliError::failure(err.to_string()))?;
                signed.push(KeyInitWorkspace { workspace, report });
            }
        }
        let report = plan
            .commit()
            .map_err(|err| CliError::failure(err.to_string()))?;
        // Seed after the commit: the head is signed with the new key, and a
        // claim signed above counts as a signed successor.
        let mut seeded = Vec::new();
        for workspace in &workspaces {
            let seed = self.seed_ceremony(&mut prompt, workspace).map_err(|err| {
                CliError::failure(format!(
                    "key created as {}, but seeding workspace {workspace} failed: {err}; \
                     run `zbrain upgrade --workspace {workspace}` to seed it",
                    report.key_id
                ))
            })?;
            seeded.push(seed);
        }
        self.write_key_init(&report, None, signed, seeded)
    }

    /// Recovery after private-key loss (ADR 0002): the new key is generated
    /// but not written until the owner types its id. Existing claims keep
    /// verifying against the retired public keys.
    fn run_key_recover(&mut self) -> Result<(), CliError> {
        let mut prompt = self.make_prompt()?;
        let recovery = crate::signing::KeyStore::recover(&self.paths, self.clock.now())
            .map_err(|err| CliError::failure(err.to_string()))?;
        let retired = recovery.retired_key_ids();
        // Every termination head of this runtime must verify, with its set,
        // under the previous anchor before anything is written: re-signing an
        // unverified head would launder whatever a writer changed.
        let heads = crate::termination::check_heads_for_rotation(
            &recovery.previous_store(),
            &self.paths.runtime_dir,
            |workspace| {
                crate::boundary::validate_workspace(&self.paths, workspace)
                    .map_err(|err| err.to_string())
            },
        )
        .map_err(|err| {
            CliError::failure(format!("key recovery refused, nothing was written: {err}"))
        })?;
        let _ = writeln!(
            self.stderr,
            "recovering the approval key: the private key is gone"
        );
        if !heads.is_empty() {
            let names: Vec<&str> = heads.iter().map(|head| head.workspace()).collect();
            let _ = writeln!(
                self.stderr,
                "termination heads verified under the previous key, re-signed after commit: {}",
                names.join(", ")
            );
        }
        if !retired.is_empty() {
            let _ = writeln!(
                self.stderr,
                "existing claims keep verifying under retired key(s): {}",
                retired.join(", ")
            );
        }
        let _ = writeln!(self.stderr, "new key id: {}", recovery.key_id());
        let _ = write!(self.stderr, "type the new key id to confirm: ");
        let _ = self.stderr.flush();
        let typed = prompt
            .read_confirmation()
            .map_err(|err| CliError::failure(err.to_string()))?;
        if typed.trim() != recovery.key_id() {
            return Err(CliError::failure(
                "key recovery denied: new key id mismatch",
            ));
        }
        let _ = writeln!(self.stderr);
        let report = recovery
            .commit()
            .map_err(|err| CliError::failure(err.to_string()))?;
        // Re-sign each verified head under the new key, carrying its counter
        // and set digest over. A crash before this point is safe: the heads
        // still verify under the retired key for signed_at before retirement.
        let store = crate::signing::KeyStore::open(&self.paths)
            .map_err(|err| CliError::failure(err.to_string()))?;
        for head in &heads {
            let resign =
                crate::coordination::acquire_workspace_lock(&self.paths, head.workspace(), true)
                    .map_err(|err| err.to_string())
                    .and_then(|_lock| {
                        crate::termination::resign_head(
                            &store,
                            &self.paths.runtime_dir,
                            head,
                            self.clock.now(),
                        )
                        .map_err(|err| err.to_string())
                    });
            if let Err(err) = resign {
                return Err(CliError::failure(format!(
                    "key recovered as {}, but re-signing the termination head of workspace {} \
                     failed: {err}; the head still verifies under the retired key, and the next \
                     revoke or supersede in {} signs a new head with the new key",
                    report.key_id,
                    head.workspace(),
                    head.workspace()
                )));
            }
        }
        self.write_key_init(&report, Some(retired), Vec::new(), Vec::new())
    }

    fn write_key_init(
        &mut self,
        report: &crate::signing::KeyInit,
        retired: Option<Vec<String>>,
        signed: Vec<KeyInitWorkspace>,
        seeded: Vec<SeedReport>,
    ) -> Result<(), CliError> {
        #[derive(Serialize)]
        struct KeyInitOutput {
            schema_version: u32,
            key_id: String,
            dir: String,
            private_key: String,
            public_key: String,
            keys_file: String,
            #[serde(skip_serializing_if = "Option::is_none")]
            recovered: Option<bool>,
            #[serde(skip_serializing_if = "Option::is_none")]
            retired_key_ids: Option<Vec<String>>,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            signed_claims: Vec<KeyInitWorkspace>,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            seeded: Vec<SeedReport>,
        }
        let recovered = retired.is_some();
        write_json(
            &mut self.stdout,
            &KeyInitOutput {
                schema_version: 1,
                key_id: report.key_id.clone(),
                dir: report.dir.display().to_string(),
                private_key: report.private_key.display().to_string(),
                public_key: report.public_key.display().to_string(),
                keys_file: report.keys_file.display().to_string(),
                recovered: recovered.then_some(true),
                retired_key_ids: retired,
                signed_claims: signed,
                seeded,
            },
        )
    }

    fn run_claim_supersede(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_claim_supersede_help();
            return Ok(());
        }
        let parsed = parse_flags(
            args,
            &[
                "tier",
                "title",
                "basis",
                "evidence",
                "support",
                "conflicts-with",
                "workspace",
            ],
        )?;
        if parsed.rest.len() != 1 {
            return Err(CliError::usage("usage: zbrain claim supersede <id> --tier <tier> --title <title> --basis <owner|evidence|derived> [--evidence <id>]... [--support <id>]... [--conflicts-with <id>]... [--workspace <name>]"));
        }
        let workspace = self.resolve_workspace(parsed.single("workspace"))?;
        let mut body = String::new();
        self.stdin
            .read_to_string(&mut body)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let id = claims::new_claim_id().map_err(|err| CliError::failure(err.to_string()))?;
        let replacement = Claim {
            claim_type: claims::OKF_CLAIM_TYPE.to_string(),
            id,
            tier: parsed.single("tier"),
            status: claims::CLAIM_STATUS_DRAFT.to_string(),
            title: parsed.single("title"),
            basis: parsed.single("basis"),
            created_at: rfc3339(self.clock.now()),
            created_by: "owner".to_string(),
            evidence_ids: parsed.all("evidence"),
            supporting_claim_ids: parsed.all("support"),
            conflicts_with: parsed.all("conflicts-with"),
            body,
            ..Claim::default()
        };
        IndexStore::new(self.paths.clone())
            .mark_dirty(&workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let claim = ClaimStore::new(self.paths.clone())
            .write_superseding_draft(&workspace, &parsed.rest[0], replacement)
            .map_err(|err| CliError::failure(err.to_string()))?;
        self.write_claim_mutation(&workspace, &claim)
    }

    fn run_claim_revoke(&mut self, args: &[String]) -> Result<(), CliError> {
        if help_requested(args) {
            self.print_claim_revoke_help();
            return Ok(());
        }
        let parsed = parse_flags(args, &["reason", "workspace"])?;
        if parsed.rest.len() != 1 || parsed.single("reason").is_empty() {
            return Err(CliError::usage(
                "usage: zbrain claim revoke <id> --reason <text> [--workspace <name>]",
            ));
        }
        let reason = parsed.single("reason");
        let workspace = self.resolve_workspace(parsed.single("workspace"))?;
        let store = ClaimStore::with_clock(self.paths.clone(), self.clock.clone());
        // The owner key and a seeded termination head are checked before
        // anything is marked dirty, so a refusal leaves every file unchanged.
        store
            .check_termination_ready(&workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        IndexStore::new(self.paths.clone())
            .mark_dirty(&workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let claim = store
            .revoke(&workspace, &parsed.rest[0], &reason)
            .map_err(|err| CliError::failure(err.to_string()))?;
        self.write_claim_mutation(&workspace, &claim)
    }

    fn write_claim_mutation(&mut self, workspace: &str, claim: &Claim) -> Result<(), CliError> {
        #[derive(Serialize)]
        struct ClaimMutationOutput<'a> {
            schema_version: u32,
            workspace: &'a str,
            id: &'a str,
            status: &'a str,
            path: &'a str,
            index_fresh: bool,
        }
        write_json(
            &mut self.stdout,
            &ClaimMutationOutput {
                schema_version: 1,
                workspace,
                id: &claim.id,
                status: &claim.status,
                path: &claim.path,
                index_fresh: false,
            },
        )
    }

    fn run_ontology(&mut self, args: &[String]) -> Result<(), CliError> {
        if args.is_empty() {
            return Err(CliError::usage(
                "ontology requires a subcommand: status, init, or validate",
            ));
        }
        if help_requested(args) {
            self.print_ontology_help();
            return Ok(());
        }
        if args[0].starts_with('-') {
            return Err(unknown_flag(&args[0]));
        }
        match args[0].as_str() {
            "status" => {
                if help_requested(&args[1..]) {
                    self.print_ontology_status_help();
                    return Ok(());
                }
                let workspace = self.parse_ontology_workspace(&args[1..], "status")?;
                let status = self.ontology_status(&workspace, true)?;
                write_json(&mut self.stdout, &status)
            }
            "validate" => {
                if help_requested(&args[1..]) {
                    self.print_ontology_validate_help();
                    return Ok(());
                }
                let workspace = self.parse_ontology_workspace(&args[1..], "validate")?;
                let status = self.ontology_status(&workspace, false)?;
                #[derive(Serialize)]
                struct OntologyValidation {
                    schema_version: u32,
                    workspace: String,
                    valid: bool,
                    registry_problems: Vec<String>,
                    profile_problems: Vec<String>,
                    competency_problems: Vec<String>,
                }
                let valid = status.registry_problems.is_empty()
                    && status.profile_problems.is_empty()
                    && status.competency_problems.is_empty();
                write_json(
                    &mut self.stdout,
                    &OntologyValidation {
                        schema_version: 1,
                        workspace,
                        valid,
                        registry_problems: status.registry_problems,
                        profile_problems: status.profile_problems,
                        competency_problems: status.competency_problems,
                    },
                )
            }
            "init" => {
                if help_requested(&args[1..]) {
                    self.print_ontology_init_help();
                    return Ok(());
                }
                let workspace = self.parse_ontology_workspace(&args[1..], "init")?;
                self.run_ontology_init(&workspace)
            }
            "proposal" => self.run_ontology_proposal(&args[1..]),
            other => Err(CliError::failure(format!(
                "unknown ontology subcommand: {other}"
            ))),
        }
    }

    fn run_ontology_proposal(&mut self, args: &[String]) -> Result<(), CliError> {
        if args.is_empty() {
            return Err(CliError::usage(
                "ontology proposal requires a subcommand: diff, approve, reject, apply, or rollback",
            ));
        }
        if help_requested(args) {
            let _ = write!(
                self.stdout,
                "Usage:\n  zbrain ontology proposal diff <proposal-id> [--workspace <name>]\n  zbrain ontology proposal approve <proposal-id> --confirm-digest <digest> [--workspace <name>]\n  zbrain ontology proposal reject <proposal-id> [--workspace <name>]\n  zbrain ontology proposal apply <proposal-id> [--workspace <name>]\n  zbrain ontology proposal rollback <proposal-id> [--workspace <name>]\n\nReview and mutate ontology proposals locally. Approval binds --confirm-digest to the exact current proposal digest; application and rollback rebuild the derived index after recovery-safe canonical mutation.\n",
            );
            return Ok(());
        }
        let action = args[0].clone();
        let parsed = parse_flags(&args[1..], &["workspace", "confirm-digest"])?;
        if parsed.rest.len() != 1 {
            return Err(CliError::usage(format!(
                "usage: zbrain ontology proposal {action} <proposal-id> [--workspace <name>]"
            )));
        }
        let proposal_id = parsed.rest[0].clone();
        let workspace = self.resolve_workspace(parsed.single("workspace"))?;
        let store = crate::ontology_apply::OntologyApplyStore::new(self.paths.clone());
        match action.as_str() {
            "diff" => {
                let proposals = crate::ontology_proposal::ProposalStore::new(self.paths.clone());
                let proposal = proposals
                    .read_proposal(&workspace, &proposal_id)
                    .map_err(|err| CliError::failure(err.to_string()))?;
                #[derive(Serialize)]
                struct ProposalDiff {
                    schema_version: u32,
                    workspace: String,
                    proposal_id: String,
                    digest: String,
                    status: String,
                    preview: crate::ontology_proposal::ProposalPreview,
                    operations: Vec<crate::ontology_proposal::ProposalOperation>,
                    source: crate::ontology_proposal::ProposalSource,
                }
                write_json(
                    &mut self.stdout,
                    &ProposalDiff {
                        schema_version: 1,
                        workspace,
                        digest: proposal.digest(),
                        proposal_id: proposal.id,
                        status: proposal.status,
                        preview: proposal.preview,
                        operations: proposal.operations,
                        source: proposal.source,
                    },
                )
            }
            "approve" => {
                let digest = parsed.single("confirm-digest");
                if digest.is_empty() {
                    return Err(CliError::usage(
                        "ontology proposal approve requires --confirm-digest <digest>",
                    ));
                }
                let proposal = store
                    .approve_proposal(&workspace, &proposal_id, &digest, "owner")
                    .map_err(|err| CliError::failure(err.to_string()))?;
                write_json(&mut self.stdout, &proposal)
            }
            "reject" => {
                let proposal = store
                    .reject_proposal(&workspace, &proposal_id, "owner")
                    .map_err(|err| CliError::failure(err.to_string()))?;
                write_json(&mut self.stdout, &proposal)
            }
            "apply" => {
                let proposal = store
                    .apply_proposal(&workspace, &proposal_id)
                    .map_err(|err| CliError::failure(err.to_string()))?;
                write_json(&mut self.stdout, &proposal)
            }
            "rollback" => {
                let proposal = store
                    .rollback_proposal(&workspace, &proposal_id)
                    .map_err(|err| CliError::failure(err.to_string()))?;
                write_json(&mut self.stdout, &proposal)
            }
            other => Err(CliError::failure(format!(
                "unknown ontology proposal subcommand: {other}"
            ))),
        }
    }

    fn parse_ontology_workspace(
        &mut self,
        args: &[String],
        subcommand: &str,
    ) -> Result<String, CliError> {
        let parsed = parse_flags(args, &["workspace"])?;
        if !parsed.rest.is_empty() {
            return Err(CliError::usage(format!(
                "usage: zbrain ontology {subcommand} [--workspace <name>]"
            )));
        }
        self.resolve_workspace(parsed.single("workspace"))
    }

    fn ontology_status(
        &self,
        workspace: &str,
        include_coverage: bool,
    ) -> Result<OntologyStatus, CliError> {
        let registry = crate::ontology::Registry::load(&self.paths, workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let profile = crate::ontology::WorkspaceProfile::load(&self.paths, workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let competency = crate::ontology::CompetencyQuestions::load(&self.paths, workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let registry_path = crate::boundary::resolve_workspace_path(
            &self.paths,
            workspace,
            crate::ontology::SUBJECTS_PATH,
        )
        .map_err(|err| CliError::failure(err.to_string()))?;
        let registry_present = std::fs::symlink_metadata(&registry_path).is_ok();
        let alias_count = registry
            .subjects
            .values()
            .map(|subject| subject.aliases.len())
            .sum();
        let (coverage, coverage_problem) = if include_coverage {
            match crate::ontology_coverage::load(&self.paths, workspace) {
                Ok(coverage) => (Some(coverage), String::new()),
                Err(err) => (None, err.to_string()),
            }
        } else {
            (None, String::new())
        };
        Ok(OntologyStatus {
            schema_version: 1,
            workspace: workspace.to_string(),
            registry_present,
            subject_count: registry.subjects.len(),
            alias_count,
            registry_problems: registry.problems,
            profile_present: profile.present,
            allowed_kinds: profile.allowed_kinds.into_iter().collect(),
            profile_problems: profile.problems,
            competency_present: competency.present,
            evaluation_count: competency.evaluation.len(),
            discovery_input_count: competency.discovery_inputs.len(),
            competency_problems: competency.problems,
            coverage,
            coverage_problem,
        })
    }

    fn run_ontology_init(&mut self, workspace: &str) -> Result<(), CliError> {
        let root = crate::boundary::validate_workspace(&self.paths, workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let _lock = crate::coordination::acquire_workspace_lock(&self.paths, workspace, true)
            .map_err(|err| CliError::failure(format!("acquire ontology init lock: {err}")))?;
        crate::transition::check_pending_transition_unlocked(&self.paths, workspace)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let ontology_dir = root.join("ontology");
        crate::paths::mkdir_all(&ontology_dir, crate::paths::RUNTIME_DIRECTORY_MODE)
            .map_err(|err| CliError::failure(err.to_string()))?;
        let files = [
            (crate::ontology::SUBJECTS_PATH, "version: 1\nsubjects: {}\n"),
            (
                crate::ontology::PROFILE_PATH,
                "version: 1\nallowed_kinds: [system, component, concept, tool, team, project]\n",
            ),
            (
                crate::ontology::COMPETENCY_PATH,
                "version: 1\nevaluation: []\ndiscovery_inputs: []\n",
            ),
        ];
        let mut created = Vec::new();
        let mut preserved = Vec::new();
        for (relative, contents) in files {
            let path = crate::boundary::resolve_workspace_path(&self.paths, workspace, relative)
                .map_err(|err| CliError::failure(err.to_string()))?;
            match write_new_file(&path, contents.as_bytes()) {
                Ok(true) => created.push(relative.to_string()),
                Ok(false) => preserved.push(relative.to_string()),
                Err(err) => {
                    return Err(CliError::failure(format!(
                        "write ontology file {relative}: {err}"
                    )))
                }
            }
        }
        #[derive(Serialize)]
        struct OntologyInit {
            schema_version: u32,
            workspace: String,
            created: Vec<String>,
            preserved: Vec<String>,
        }
        write_json(
            &mut self.stdout,
            &OntologyInit {
                schema_version: 1,
                workspace: workspace.to_string(),
                created,
                preserved,
            },
        )
    }

    fn run_workspace(&mut self, args: &[String]) -> Result<(), CliError> {
        if args.is_empty() {
            return Err(CliError::usage(
                "workspace requires a subcommand: create or current",
            ));
        }
        if help_requested(args) {
            self.print_workspace_help();
            return Ok(());
        }
        if args[0].starts_with('-') {
            return Err(unknown_flag(&args[0]));
        }
        match args[0].as_str() {
            "create" => {
                if help_requested(&args[1..]) {
                    self.print_workspace_create_help();
                    return Ok(());
                }
                let parsed = parse_flags(&args[1..], NO_FLAGS)?;
                if parsed.rest.len() != 1 {
                    return Err(CliError::usage("usage: zbrain workspace create <name>"));
                }
                create_workspace(&self.paths, &parsed.rest[0], &self.clock)
                    .map_err(|err| CliError::failure(err.to_string()))?;
                let _ = writeln!(self.stdout, "workspace created: {}", parsed.rest[0]);
                Ok(())
            }
            "current" => {
                if help_requested(&args[1..]) {
                    self.print_workspace_current_help();
                    return Ok(());
                }
                let parsed = parse_flags(&args[1..], NO_FLAGS)?;
                if !parsed.rest.is_empty() {
                    return Err(CliError::usage("workspace current accepts no arguments"));
                }
                let current = resolve_current_workspace(&self.paths)
                    .map_err(|err| CliError::failure(err.to_string()))?;
                let encoded =
                    marshal_current(&current).map_err(|err| CliError::failure(err.to_string()))?;
                self.stdout
                    .write_all(&encoded)
                    .map_err(|err| CliError::failure(err.to_string()))?;
                Ok(())
            }
            other => Err(CliError::failure(format!(
                "unknown workspace subcommand: {other}"
            ))),
        }
    }

    fn resolve_workspace(&self, workspace: String) -> Result<String, CliError> {
        let mut name = workspace;
        if name.is_empty() {
            let current = resolve_current_workspace(&self.paths)
                .map_err(|err| CliError::failure(err.to_string()))?;
            name = current.workspace;
        }
        crate::boundary::validate_workspace(&self.paths, &name)
            .map_err(|err| CliError::failure(err.to_string()))?;
        Ok(name)
    }
}

#[derive(Serialize)]
struct OntologyStatus {
    schema_version: u32,
    workspace: String,
    registry_present: bool,
    subject_count: usize,
    alias_count: usize,
    registry_problems: Vec<String>,
    profile_present: bool,
    allowed_kinds: Vec<String>,
    profile_problems: Vec<String>,
    competency_present: bool,
    evaluation_count: usize,
    discovery_input_count: usize,
    competency_problems: Vec<String>,
    coverage: Option<crate::ontology_coverage::OntologyCoverage>,
    #[serde(skip_serializing_if = "String::is_empty")]
    coverage_problem: String,
}

/// Create `path` without ever replacing an existing ontology file. Bytes are
/// written to a temporary sibling and atomically published with a hard link,
/// so a failed or interrupted write never leaves a partially written target.
fn write_new_file(path: &std::path::Path, contents: &[u8]) -> std::io::Result<bool> {
    use std::os::unix::fs::OpenOptionsExt;

    let parent = path.parent().expect("ontology file path has parent");
    let file_name = path
        .file_name()
        .expect("ontology file path has a name")
        .to_string_lossy();
    let mut temporary_path = None;
    for attempt in 0..64 {
        let candidate = parent.join(format!(
            ".{file_name}.{}.{}.tmp",
            std::process::id(),
            attempt
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        match options.open(&candidate) {
            Ok(mut file) => {
                let outcome = file.write_all(contents).and_then(|()| file.sync_all());
                drop(file);
                if let Err(err) = outcome {
                    let _ = std::fs::remove_file(&candidate);
                    return Err(err);
                }
                temporary_path = Some(candidate);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    let Some(temporary_path) = temporary_path else {
        return Err(std::io::Error::other(
            "create ontology temporary file: exhausted attempts",
        ));
    };
    match std::fs::hard_link(&temporary_path, path) {
        Ok(()) => {
            let _ = std::fs::remove_file(&temporary_path);
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = std::fs::remove_file(&temporary_path);
            match std::fs::symlink_metadata(path) {
                Ok(info) if info.is_file() => Ok(false),
                Ok(_) => Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("{:?} exists and is not a regular file", path.display()),
                )),
                Err(err) => Err(err),
            }
        }
        Err(err) => {
            let _ = std::fs::remove_file(&temporary_path);
            Err(err)
        }
    }
}

struct StderrWriter;

impl std::io::Write for StderrWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        std::io::stderr().write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        std::io::stderr().flush()
    }
}

fn write_json(writer: &mut Box<dyn Write>, value: &impl Serialize) -> Result<(), CliError> {
    let mut encoded =
        serde_json::to_string_pretty(value).map_err(|err| CliError::failure(err.to_string()))?;
    encoded.push('\n');
    writer
        .write_all(encoded.as_bytes())
        .map_err(|err| CliError::failure(err.to_string()))
}

#[derive(Debug, Default)]
struct ParsedFlags {
    values: HashMap<String, Vec<String>>,
    rest: Vec<String>,
}

impl ParsedFlags {
    fn single(&self, name: &str) -> String {
        self.values
            .get(name)
            .and_then(|values| values.last().cloned())
            .unwrap_or_default()
    }

    fn all(&self, name: &str) -> Vec<String> {
        self.values.get(name).cloned().unwrap_or_default()
    }
}

fn parse_flags(args: &[String], allowed: &[&str]) -> Result<ParsedFlags, CliError> {
    let mut flags = ParsedFlags::default();
    let mut rest = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if let Some(name) = arg.strip_prefix("--") {
            if !allowed.contains(&name) {
                return Err(unknown_flag(arg));
            }
            if index + 1 >= args.len() || args[index + 1].starts_with("--") {
                return Err(CliError::usage(format!("flag {arg} requires a value")));
            }
            flags
                .values
                .entry(name.to_string())
                .or_default()
                .push(args[index + 1].clone());
            index += 2;
            continue;
        }
        if arg.starts_with('-') {
            return Err(unknown_flag(arg));
        }
        rest.push(arg.clone());
        index += 1;
    }
    flags.rest = rest;
    Ok(flags)
}

struct ParsedAskFlags {
    workspace: String,
    includes: Vec<String>,
    after: String,
    before: String,
    as_of: String,
    rest: Vec<String>,
}

fn parse_ask_flags(args: &[String]) -> Result<ParsedAskFlags, CliError> {
    let parsed = parse_flags(args, &["workspace", "include", "after", "before", "as-of"])?;
    Ok(ParsedAskFlags {
        workspace: parsed.single("workspace"),
        includes: parsed.all("include"),
        after: parsed.single("after"),
        before: parsed.single("before"),
        as_of: parsed.single("as-of"),
        rest: parsed.rest,
    })
}

fn unknown_flag(arg: &str) -> CliError {
    CliError::usage(format!("unknown flag: {arg}"))
}

const NO_FLAGS: &[&str] = &[];

fn help_requested(args: &[String]) -> bool {
    args.len() == 1 && (args[0] == "--help" || args[0] == "-h" || args[0] == "help")
}

pub fn new_app(paths: Paths) -> App {
    App {
        stdout: Box::new(std::io::stdout()),
        stderr: Box::new(std::io::stderr()),
        stdin: Box::new(std::io::stdin()),
        paths,
        prompt: PromptSource::Stdin,
        clock: std::sync::Arc::new(SystemClock),
    }
}

/// One approved claim `upgrade` leaves unsigned, with the owner commands that
/// retire it. The supersede command reads the replacement body from stdin.
#[derive(Serialize)]
struct UnsignedClaimEntry {
    id: String,
    title: String,
    reason: String,
    supersede: String,
    revoke: String,
}

impl UnsignedClaimEntry {
    fn new(workspace: &str, claim: crate::lifecycle::UnsignedApprovedClaim) -> Self {
        let mut supersede = format!(
            "zbrain claim supersede {} --tier {} --title {} --basis {}",
            shell_word(&claim.id),
            shell_word(&claim.tier),
            shell_word(&claim.title),
            shell_word(&claim.basis)
        );
        for (flag, ids) in [
            ("--evidence", &claim.evidence_ids),
            ("--support", &claim.supporting_claim_ids),
            ("--conflicts-with", &claim.conflicts_with),
        ] {
            for id in ids {
                supersede.push_str(&format!(" {flag} {}", shell_word(id)));
            }
        }
        supersede.push_str(&format!(" --workspace {}", shell_word(workspace)));
        let revoke = format!(
            "zbrain claim revoke {} --reason {} --workspace {}",
            shell_word(&claim.id),
            shell_word("<reason>"),
            shell_word(workspace)
        );
        Self {
            id: claim.id,
            title: claim.title,
            reason: claim.reason,
            supersede,
            revoke,
        }
    }
}

/// Quote `value` as one POSIX shell word; plain words stay bare.
fn shell_word(value: &str) -> String {
    let plain = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./:@%+=,".contains(c));
    if plain {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

fn drift_status_str(status: crate::evidence::EvidenceDriftStatus) -> &'static str {
    match status {
        crate::evidence::EvidenceDriftStatus::Unchanged => "unchanged",
        crate::evidence::EvidenceDriftStatus::Changed => "changed",
        crate::evidence::EvidenceDriftStatus::Missing => "missing",
        crate::evidence::EvidenceDriftStatus::Uncheckable => "uncheckable",
    }
}

impl App {
    fn print_help(&mut self) {
        let _ = write!(
            self.stdout,
            "zbrain - Rust-native OKF trusted memory CLI\n\
             \n\
             Usage:\n\
             \x20 zbrain <command> [arguments]\n\
             \x20 zbrain <command> --help\n\
             \n\
             Commands:\n\
             \x20 setup\n\
             \x20 workspace create <name>\n\
             \x20 workspace current\n\
             \x20 ontology status|init|validate [--workspace <name>]\n\
             \x20 evidence add --file <path> --origin <uri-or-path> [--media-type <type>] [--workspace <name>]\n\
             \x20 evidence check [--workspace <name>]\n\
             \x20 claim draft --tier <tier> --title <title> --basis <owner|evidence|derived> [--evidence <id>]... [--support <id>]... [--conflicts-with <id>]... [--workspace <name>]\n\
             \x20 claim approve <id> [--workspace <name>]\n\
             \x20 claim supersede <id> --tier <tier> --title <title> --basis <owner|evidence|derived> [--evidence <id>]... [--support <id>]... [--conflicts-with <id>]... [--workspace <name>]\n\
             \x20 claim revoke <id> --reason <text> [--workspace <name>]\n\
             \x20 upgrade [--workspace <name>]\n\
             \x20 reindex [--workspace <name>] [--embed]\n\
             \x20 ask [--workspace <name>] [--include <name>]... [--embed] [--ontology] <query>\n\
             \x20 status [--workspace <name>]\n\
             \x20 doctor [--workspace <name>] [--probe-embedder]\n\
             \x20 mcp serve\n\
             \x20 view\n\
             \x20 approval show <challenge-id>\n\
             \x20 approval grant <challenge-id>\n\
             \x20 key init [--exclude <id>]... | key init --recover\n\
             \x20 version\n\
             \n\
             Use `zbrain <command> --help` for command-specific help.\n"
        );
    }

    fn print_setup_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain setup\n\nPrepare the runtime directory and extract embedded assets.\n"
        );
    }

    fn print_version_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain version\n\nPrint the CLI version.\n"
        );
    }

    fn print_workspace_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage:\n  zbrain workspace create <name>\n  zbrain workspace current\n\nManage the active workspace.\n"
        );
    }

    fn print_workspace_create_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain workspace create <name>\n\nCreate a workspace using a lowercase name, digits, or hyphens.\n"
        );
    }

    fn print_workspace_current_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain workspace current\n\nPrint the active workspace as JSON.\n"
        );
    }

    fn print_ontology_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage:\n  zbrain ontology status [--workspace <name>]\n  zbrain ontology init [--workspace <name>]\n  zbrain ontology validate [--workspace <name>]\n  zbrain ontology proposal <diff|approve|reject|apply|rollback> ...\n\nInspect and initialize the workspace-local advisory ontology configuration.\n"
        );
    }

    fn print_ontology_status_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain ontology status [--workspace <name>]\n\nPrint registry, profile and competency-question health as JSON. Status is read-only and writes nothing.\n"
        );
    }

    fn print_ontology_init_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain ontology init [--workspace <name>]\n\nCreate missing ontology/subjects.yaml, ontology/profile.yaml and ontology/competency.yaml. Existing files are preserved byte-for-byte, so repeated init is safe.\n"
        );
    }

    fn print_ontology_validate_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain ontology validate [--workspace <name>]\n\nValidate ontology configuration files and print structured problems as JSON. Validation is read-only.\n"
        );
    }

    fn print_evidence_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage:\n  zbrain evidence add --file <path> --origin <uri-or-path> [--media-type <type>] [--workspace <name>]\n  zbrain evidence check [--workspace <name>]\n\nSnapshot local files as immutable evidence and check origin drift.\n"
        );
    }

    fn print_evidence_check_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain evidence check [--workspace <name>]\n\nRe-hash each evidence snapshot origin and report drift as JSON.\n\nOptions:\n  --workspace <name>       Target workspace; defaults to the current workspace\n"
        );
    }

    fn print_evidence_add_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain evidence add --file <path> --origin <uri-or-path> [--media-type <type>] [--workspace <name>]\n\nOptions:\n  --file <path>             Local source file to snapshot\n  --origin <uri-or-path>    Origin recorded in evidence metadata\n  --media-type <type>      Optional media type\n  --workspace <name>       Target workspace; defaults to the current workspace\n"
        );
    }

    fn print_claim_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage:\n  zbrain claim draft --tier <tier> --title <title> --basis <owner|evidence|derived> [--evidence <id>]... [--support <id>]... [--conflicts-with <id>]... [--workspace <name>]\n  zbrain claim approve <id> [--workspace <name>]\n  zbrain claim supersede <id> --tier <tier> --title <title> --basis <owner|evidence|derived> [--evidence <id>]... [--support <id>]... [--conflicts-with <id>]... [--workspace <name>]\n  zbrain claim revoke <id> --reason <text> [--workspace <name>]\n\nManage the four-state OKF claim lifecycle.\n"
        );
    }

    fn print_claim_draft_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain claim draft --tier <tier> --title <title> --basis <owner|evidence|derived> [options]\n\nOptions:\n  --tier <tier>             Claim tier\n  --title <title>           Claim title\n  --basis <basis>           owner, evidence, or derived\n  --evidence <id>           Evidence ID; repeat for multiple IDs\n  --support <id>            Supporting claim ID; repeat for multiple IDs\n  --conflicts-with <id>     Conflicting claim ID; repeat for multiple IDs\n  --workspace <name>       Target workspace; defaults to the current workspace\n\nThe claim body is read from stdin.\n"
        );
    }

    fn print_claim_approve_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain claim approve <id> [--workspace <name>]\n\nPromote a valid draft claim through the owner ceremony: confirm the last 16\nhex characters of the action digest in an interactive TTY.\n\nApproving a draft that supersedes records each superseded claim in the\nworkspace termination set, so it needs the owner key and a seeded\nworkspace (`zbrain upgrade`); a plain approve does not need a seed.\n"
        );
    }

    fn print_key_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage:\n  zbrain key init [--exclude <id>]...\n  zbrain key init --recover\n\nManage the owner approval key (ADR 0002).\n"
        );
    }

    fn print_key_init_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain key init [--exclude <id>]... | zbrain key init --recover\n\nCreate the owner approval key at $XDG_CONFIG_HOME/zbrain-keys\n(fallback ~/.config/zbrain-keys): directory 0700, files 0600. Refuses a\nsymlinked key path, a path inside ZBRAIN_HOME, looser modes, and an existing\nkey (no rotation command ships; --recover replaces a lost key).\n\nWhen approved claims exist, each workspace's claims are listed (id, title,\napproval time, digest) and the owner confirms the batch digest suffix in a\nTTY. Confirmed claims are signed with the new key; claims named with\n--exclude stay unsigned and untrusted. The key is committed last, so a\nrefused or interrupted run writes no key. Run `zbrain upgrade` first.\n\nAfter the key is committed, key init seeds the termination head of every\nworkspace that has none, in the same TTY ceremony as `zbrain upgrade` step\n4, so it needs a TTY whenever a workspace exists. It stops at the first seed\nthat fails; the key stays, and `zbrain upgrade --workspace <name>` seeds\neach workspace still unseeded (`zbrain doctor` names them).\n\n--recover  After private-key loss: generate a new key, print its key id, and\n           write it only when the owner types that id. Previous keys are\n           retired, so existing claims keep verifying. Every termination\n           head of this runtime must first verify, with its set, under the\n           previous key, or nothing is written; each is then re-signed\n           under the new key.\n"
        );
    }

    fn print_claim_supersede_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain claim supersede <id> --tier <tier> --title <title> --basis <owner|evidence|derived> [options]\n\nOptions:\n  --tier <tier>             Replacement claim tier\n  --title <title>           Replacement claim title\n  --basis <basis>           owner, evidence, or derived\n  --evidence <id>           Evidence ID; repeat for multiple IDs\n  --support <id>            Supporting claim ID; repeat for multiple IDs\n  --conflicts-with <id>     Conflicting claim ID; repeat for multiple IDs\n  --workspace <name>       Target workspace; defaults to the current workspace\n\nThe replacement claim body is read from stdin.\n"
        );
    }

    fn print_claim_revoke_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain claim revoke <id> --reason <text> [--workspace <name>]\n\nRevoke an approved claim with an operator-provided reason.\n\nRevoking records the claim in the workspace termination set and advances its\nowner-signed head, so it needs the owner key (`zbrain key init`). A workspace\nwith no termination head is refused until `zbrain upgrade` seeds it; a missing\nor loose key is refused with every file unchanged.\n"
        );
    }

    fn print_upgrade_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain upgrade [--workspace <name>]\n\nBring a workspace to the current trust format. Steps run in order and each\nis re-detected on the next run, so re-running after an interrupted run is\nsafe and a run with nothing to do writes nothing:\n\n  1. Convert legacy zbrain claim files to OKF concepts.\n  2. With an owner key: upgrade approved claims that carry a valid\n     pre-release v1 owner signature to the workspace-bound v2 signature, in\n     one TTY ceremony (id, title, approval time, digest, then the last 16\n     hex characters of the batch action digest).\n  3. List every approved claim that still has no valid owner signature,\n     with the supersede and revoke commands that retire it. Supersede reads\n     the replacement body from stdin and writes a draft; the old claim is\n     retired when the owner approves that draft.\n  4. With an owner key: seed the workspace termination head in a TTY\n     ceremony. It lists each revoked or superseded claim (id, kind, time,\n     by), the entry count and the set digest, then asks for the last 16\n     hex characters of the set digest, even when the set is empty. A head\n     that verifies is skipped; a head that does not verify is refused.\n     Revoke and supersede refuse until the workspace is seeded.\n\nIt never signs a claim without a valid signature: legacy claims are signed\nonly by `zbrain key init`. Run `zbrain upgrade` before `zbrain key init`.\n"
        );
    }

    fn print_reindex_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain reindex [--workspace <name>] [--embed]\n\nRebuild the disposable workspace index.\n\nOptions:\n  --embed        Also compute and store loopback embedding vectors\n"
        );
    }

    fn print_view_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain view [--workspace <name>]...\n\nServe the embedded read-only viewer over loopback (127.0.0.1).\n\nIt shows only the default workspace, as configured when it starts. Name one or\nmore workspaces with --workspace to show exactly those instead; the first one\nopens at /. Expired, revoked and unverified claims are never shown, and drafts\nhave their own page, marked as not approved.\n\nThe viewer binds loopback only, accepts only Host 127.0.0.1:<port> or\nlocalhost:<port>, sends strict CSP and nosniff headers, has no CORS, and\nreturns 405 for every method other than GET and HEAD.\n"
        );
    }

    fn print_approval_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage:\n  zbrain approval show <challenge-id>\n  zbrain approval grant <challenge-id>\n\nRun the local owner-pinned approval ceremony for a lifecycle challenge.\n"
        );
    }

    fn print_approval_show_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain approval show <challenge-id>\n\nPrint the challenge action summary as JSON. A batch challenge lists every\nbound item with its canonical draft digest.\n"
        );
    }

    fn print_approval_grant_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain approval grant <challenge-id>\n\nConfirm the last 16 hex characters of the action digest in an interactive\nTTY, then verify and print the one-time token as JSON for later apply.\nA batch challenge walks every bound item in order; each item must be\nconfirmed by its digest suffix or skipped with the literal input \"skip\",\nand one token is issued for the whole batch when at least one item is\ngranted.\n"
        );
    }

    fn print_ask_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain ask [--workspace <name>] [--include <name>]... [--embed] [--ontology] [--after <time>] [--before <time>] [--as-of <time>] <query>\n\nReturn trusted context JSON without calling an LLM.\n\nOptions:\n  --workspace <name>       Primary workspace; defaults to the current workspace\n  --include <name>         Explicit read-only secondary workspace; repeatable\n  --embed                  Also use local embedding vectors; defaults to lexical-only\n  --ontology               Also use bounded advisory ontology expansion; opt-in\n  --after <rfc3339>        Filter claims verified/created at or after timestamp\n  --before <rfc3339>       Filter claims verified/created at or before timestamp\n  --as-of <rfc3339>        Reconstruct active state at point in time\n"
        );
    }

    fn print_mcp_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain mcp serve\n\nServe the trusted-agent MCP gateway over stdio.\n"
        );
    }

    fn print_mcp_serve_help(&mut self) {
        let _ = write!(
            self.stdout,
            "Usage: zbrain mcp serve\n\nRun the MCP stdio gateway. stdout is protocol-only; diagnostics go to stderr.\n"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::{
        ChallengeItem, ChallengePrepare, ChallengeStore, CHALLENGE_OPERATION_APPROVE,
    };
    use crate::claims::{CLAIM_BASIS_OWNER, CLAIM_STATUS_APPROVED, OKF_CLAIM_TYPE};
    use crate::paths::Options;
    use chrono::{TimeZone, Utc};
    use std::cell::RefCell;
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct SharedOut(Rc<RefCell<Vec<u8>>>);

    impl Write for SharedOut {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct Fixture {
        _dir: PathBuf,
        out: SharedOut,
        err: SharedOut,
    }

    fn fixture() -> (App, Fixture) {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "zbrain-cli-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut paths = Paths::resolve(Options {
            cwd: Some(dir.join("project")),
            home_dir: Some(dir.clone()),
            runtime_dir: Some(dir.join(".zbrain")),
        })
        .unwrap();
        paths.key_dir = crate::signing::test_key_dir();
        let out = SharedOut::default();
        let err = SharedOut::default();
        let app = App {
            stdout: Box::new(out.clone()),
            stderr: Box::new(err.clone()),
            stdin: Box::new(Cursor::new(Vec::new())),
            paths,
            prompt: PromptSource::Scripted(Vec::new()),
            clock: std::sync::Arc::new(crate::clock::FixedClock::new(
                Utc.with_ymd_and_hms(2026, 7, 29, 0, 0, 0).unwrap(),
            )),
        };
        (
            app,
            Fixture {
                _dir: dir,
                out,
                err,
            },
        )
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn stdout_text(fix: &Fixture) -> String {
        String::from_utf8(fix.out.0.borrow().clone()).unwrap()
    }

    fn run(app: &mut App, fix: &Fixture, argv: &[&str]) -> Result<(), CliError> {
        fix.out.0.borrow_mut().clear();
        fix.err.0.borrow_mut().clear();
        app.run(&args(argv))
    }

    fn run_ok(app: &mut App, fix: &Fixture, argv: &[&str]) -> String {
        run(app, fix, argv).unwrap_or_else(|err| panic!("run({argv:?}) error = {err}"));
        stdout_text(fix)
    }

    fn setup_research(app: &mut App, fix: &Fixture) {
        run_ok(app, fix, &["setup"]);
        run_ok(app, fix, &["workspace", "create", "research"]);
    }

    fn draft_id(app: &mut App, fix: &Fixture, title: &str, body: &str) -> String {
        app.stdin = Box::new(Cursor::new(body.as_bytes().to_vec()));
        let out = run_ok(
            app,
            fix,
            &[
                "claim", "draft", "--tier", "projects", "--title", title, "--basis", "owner",
            ],
        );
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        parsed["id"].as_str().unwrap().to_string()
    }

    /// Answers the owner ceremony with the digest suffix the CLI will ask for.
    fn approve_via_cli(app: &mut App, fix: &Fixture, id: &str) -> String {
        let store = ClaimStore::with_clock(app.paths.clone(), app.clock.clone());
        let prepare = store.approve_challenge_prepare("research", id).unwrap();
        let suffix = crate::approval::action_digest_suffix(
            &crate::approval::compute_challenge_action_digest(&prepare),
        )
        .to_string();
        app.prompt = PromptSource::Scripted(vec![suffix]);
        run_ok(app, fix, &["claim", "approve", id])
    }

    #[test]
    fn setup_prints_text_summary() {
        let (mut app, fix) = fixture();
        let out = run_ok(&mut app, &fix, &["setup"]);
        assert!(out.contains("zbrain setup complete"), "{out}");
        assert!(out.contains("config_created: true"), "{out}");
        assert!(out.contains("assets_copied: 21"), "{out}");
    }

    #[test]
    fn root_help_lists_commands() {
        let (mut app, fix) = fixture();
        let out = run_ok(&mut app, &fix, &["--help"]);
        for want in [
            "zbrain - Rust-native OKF trusted memory CLI",
            "claim draft --tier <tier>",
            "approval grant <challenge-id>",
            "Use `zbrain <command> --help` for command-specific help.",
        ] {
            assert!(out.contains(want), "help missing {want:?}:\n{out}");
        }
    }

    #[test]
    fn upgrade_and_key_init_help_name_the_termination_head_seed() {
        let (mut app, fix) = fixture();
        let upgrade = run_ok(&mut app, &fix, &["upgrade", "--help"]);
        for want in [
            "4. With an owner key: seed the workspace termination head",
            "hex characters of the set digest, even when the set is empty",
            "that verifies is skipped; a head that does not verify is refused",
        ] {
            assert!(
                upgrade.contains(want),
                "upgrade help missing {want:?}:\n{upgrade}"
            );
        }
        let key_init = run_ok(&mut app, &fix, &["key", "init", "--help"]);
        for want in [
            "key init seeds the termination head of every",
            "so it needs a TTY whenever a workspace exists",
            "each is then re-signed\n           under the new key",
        ] {
            assert!(
                key_init.contains(want),
                "key init help missing {want:?}:\n{key_init}"
            );
        }
    }

    #[test]
    fn workspace_create_current_round_trip() {
        let (mut app, fix) = fixture();
        setup_research(&mut app, &fix);
        let out = run_ok(&mut app, &fix, &["workspace", "current"]);
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["workspace"], "research");
        assert_eq!(parsed["secondary_workspaces"], serde_json::json!([]));
    }

    #[test]
    fn evidence_add_and_lifecycle_json() {
        let (mut app, fix) = fixture();
        setup_research(&mut app, &fix);
        let source = fix._dir.join("source.txt");
        std::fs::write(&source, b"source bytes").unwrap();
        let out = run_ok(
            &mut app,
            &fix,
            &[
                "evidence",
                "add",
                "--file",
                source.to_str().unwrap(),
                "--origin",
                "file://source.txt",
                "--media-type",
                "text/plain",
            ],
        );
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["schema_version"], 1);
        assert!(parsed["id"].as_str().unwrap().starts_with("evd_"));
        assert_eq!(parsed["deduped"], false);

        let id = draft_id(&mut app, &fix, "CLI Claim", "Claim body\n");
        let out = approve_via_cli(&mut app, &fix, &id);
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["status"], "approved");
        assert_eq!(parsed["index_fresh"], false);
    }

    #[test]
    fn claim_transitions_round_trip() {
        let (mut app, fix) = fixture();
        setup_research(&mut app, &fix);
        let id = draft_id(&mut app, &fix, "Original", "Original body\n");
        approve_via_cli(&mut app, &fix, &id);
        app.prompt = PromptSource::Scripted(Vec::new());
        let err = run(&mut app, &fix, &["claim", "approve", &id]).unwrap_err();
        assert!(
            err.to_string()
                .contains("only draft claims can be approved"),
            "{err}"
        );

        app.stdin = Box::new(Cursor::new(b"Replacement body\n".to_vec()));
        let out = run_ok(
            &mut app,
            &fix,
            &[
                "claim",
                "supersede",
                &id,
                "--tier",
                "projects",
                "--title",
                "Replacement",
                "--basis",
                "owner",
            ],
        );
        let replacement: String = serde_json::from_str::<serde_json::Value>(&out).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        approve_via_cli(&mut app, &fix, &replacement);
        run_ok(
            &mut app,
            &fix,
            &["claim", "revoke", &replacement, "--reason", "withdrawn"],
        );

        let store = ClaimStore::new(app.paths.clone());
        assert_eq!(store.read("research", &id).unwrap().status, "superseded");
        assert_eq!(
            store.read("research", &replacement).unwrap().status,
            "revoked"
        );
    }

    #[test]
    fn claim_approve_refuses_wrong_digest() {
        let (mut app, fix) = fixture();
        setup_research(&mut app, &fix);
        let id = draft_id(&mut app, &fix, "Wrong Digest", "wrong digest body\n");
        app.prompt = PromptSource::Scripted(vec!["0000000000000000".to_string()]);
        let err = run(&mut app, &fix, &["claim", "approve", &id]).unwrap_err();
        assert!(err.to_string().contains("digest suffix mismatch"), "{err}");
        let store = ClaimStore::new(app.paths.clone());
        assert_eq!(store.read("research", &id).unwrap().status, "draft");
    }

    #[test]
    fn reindex_and_ask_ready() {
        let (mut app, fix) = fixture();
        setup_research(&mut app, &fix);
        let id = draft_id(&mut app, &fix, "Trusted Ask", "local trusted answer\n");
        approve_via_cli(&mut app, &fix, &id);
        let out = run_ok(&mut app, &fix, &["reindex"]);
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["schema_version"], 1);
        assert_eq!(parsed["rebuild_state"], "clean");
        let out = run_ok(&mut app, &fix, &["ask", "local", "trusted"]);
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["status"], "ready");
        assert_eq!(parsed["claims"][0]["id"], serde_json::json!(id));
    }

    #[test]
    fn ask_gap_is_success() {
        let (mut app, fix) = fixture();
        setup_research(&mut app, &fix);
        run_ok(&mut app, &fix, &["reindex"]);
        let out = run_ok(&mut app, &fix, &["ask", "missing", "claim"]);
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["status"], "gap");
    }

    #[test]
    fn doctor_healthy_then_dirty() {
        let (mut app, fix) = fixture();
        setup_research(&mut app, &fix);
        run_ok(&mut app, &fix, &["reindex"]);
        let out = run_ok(&mut app, &fix, &["doctor"]);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&out).unwrap()["status"],
            "healthy"
        );
        draft_id(&mut app, &fix, "Dirty Probe", "dirty body\n");
        let err = run(&mut app, &fix, &["doctor"]).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&stdout_text(&fix)).unwrap()["status"],
            "degraded"
        );
    }

    #[test]
    fn approval_single_ceremony_through_cli() {
        let (mut app, fix) = fixture();
        setup_research(&mut app, &fix);
        let id = draft_id(&mut app, &fix, "Ceremony Claim", "Ceremony claim\n");

        let store = ClaimStore::with_clock(app.paths.clone(), app.clock.clone());
        let prepared = store
            .prepare_challenge(
                "research",
                ChallengePrepare {
                    workspace: "research".to_string(),
                    operation: CHALLENGE_OPERATION_APPROVE.to_string(),
                    claim_id: id.clone(),
                    ..ChallengePrepare::default()
                },
            )
            .unwrap();

        let out = run_ok(
            &mut app,
            &fix,
            &["approval", "show", &prepared.challenge.id],
        );
        let shown: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            shown["challenge_id"],
            serde_json::json!(prepared.challenge.id)
        );
        assert_eq!(shown["operation"], "approve");

        let suffix =
            crate::approval::action_digest_suffix(&prepared.challenge.action_digest).to_string();
        app.prompt = PromptSource::Scripted(vec![suffix]);
        let out = run_ok(
            &mut app,
            &fix,
            &["approval", "grant", &prepared.challenge.id],
        );
        let granted: serde_json::Value = serde_json::from_str(&out).unwrap();
        let token = granted["token"].as_str().unwrap().to_string();
        assert!(!token.is_empty());

        let approved = store
            .apply_challenge(
                "research",
                &prepared.challenge.id,
                &token,
                Default::default(),
            )
            .unwrap();
        assert_eq!(approved.status, CLAIM_STATUS_APPROVED);

        app.prompt = PromptSource::Scripted(vec!["0000000000000000".to_string()]);
        let challenge_store = ChallengeStore::with_clock(app.paths.clone(), app.clock.clone());
        let second = challenge_store
            .prepare(
                "research",
                ChallengePrepare {
                    workspace: "research".to_string(),
                    operation: CHALLENGE_OPERATION_APPROVE.to_string(),
                    claim_id: id.clone(),
                    ..ChallengePrepare::default()
                },
            )
            .unwrap();
        let err = run(&mut app, &fix, &["approval", "grant", &second.challenge.id]).unwrap_err();
        assert!(err.to_string().contains("suffix"), "{err}");
    }

    #[test]
    fn approval_grant_requires_tty_without_script() {
        let (mut app, fix) = fixture();
        setup_research(&mut app, &fix);
        app.prompt = PromptSource::Stdin;
        let err = run(
            &mut app,
            &fix,
            &["approval", "grant", "chg_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
        )
        .unwrap_err();
        // Either the challenge is missing or stdin is not a TTY; a piped test
        // process must never reach an interactive read.
        assert!(
            err.to_string().contains("TTY") || err.to_string().contains("not found"),
            "{err}"
        );
    }

    #[test]
    fn approval_batch_partial_and_skip_all_through_cli() {
        let (mut app, fix) = fixture();
        setup_research(&mut app, &fix);
        let ids = [
            draft_id(&mut app, &fix, "Batch One", "one body\n"),
            draft_id(&mut app, &fix, "Batch Two", "two body\n"),
            draft_id(&mut app, &fix, "Batch Three", "three body\n"),
        ];
        let store = ClaimStore::new(app.paths.clone());
        let prepared = store
            .prepare_batch_challenge(
                "research",
                ids.iter()
                    .map(|id| ChallengeItem {
                        claim_id: id.clone(),
                        ..ChallengeItem::default()
                    })
                    .collect(),
            )
            .unwrap();
        let suffix_of = |claim_id: &str| {
            store
                .canonical_digest("research", claim_id)
                .map(|(_, digest)| crate::approval::action_digest_suffix(&digest).to_string())
                .unwrap()
        };
        app.prompt = PromptSource::Scripted(vec![
            suffix_of(&ids[0]),
            "skip".to_string(),
            suffix_of(&ids[2]),
        ]);
        let out = run_ok(
            &mut app,
            &fix,
            &["approval", "grant", &prepared.challenge.id],
        );
        let granted: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(!granted["token"].as_str().unwrap().is_empty());
        assert_eq!(granted["granted_items"].as_array().unwrap().len(), 2);
        assert_eq!(granted["skipped_items"].as_array().unwrap().len(), 1);

        let skip_ids = [
            draft_id(&mut app, &fix, "Batch Four", "four body\n"),
            draft_id(&mut app, &fix, "Batch Five", "five body\n"),
        ];
        let skip_prepared = store
            .prepare_batch_challenge(
                "research",
                skip_ids
                    .iter()
                    .map(|id| ChallengeItem {
                        claim_id: id.clone(),
                        ..ChallengeItem::default()
                    })
                    .collect(),
            )
            .unwrap();
        app.prompt = PromptSource::Scripted(vec!["skip".to_string(), "skip".to_string()]);
        let out = run_ok(
            &mut app,
            &fix,
            &["approval", "grant", &skip_prepared.challenge.id],
        );
        let skipped: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(skipped.get("token").is_none() || skipped["token"].is_null());
        assert_eq!(skipped["skipped_items"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn exit_codes_match_oracle() {
        // Each case runs on a fresh app: claim mutations mark the index dirty
        // before failing, so state must not leak between cases (mirrors Go's
        // per-case testApp).
        let fresh = || {
            let (mut app, fix) = fixture();
            setup_research(&mut app, &fix);
            run_ok(&mut app, &fix, &["reindex"]);
            (app, fix)
        };
        let code = |result: Result<(), CliError>| match result {
            Ok(()) => 0,
            Err(err) => err.exit_code(),
        };
        let (mut app, fix) = fresh();
        assert_eq!(code(run(&mut app, &fix, &["--help"])), 0);
        let (mut app, fix) = fresh();
        assert_eq!(code(run(&mut app, &fix, &["bogus"])), 1);
        let (mut app, fix) = fresh();
        assert_eq!(code(run(&mut app, &fix, &["--bogus"])), 2);
        let (mut app, fix) = fresh();
        assert_eq!(code(run(&mut app, &fix, &["claim", "bogus"])), 1);
        let (mut app, fix) = fresh();
        assert_eq!(code(run(&mut app, &fix, &["ask"])), 2);
        let (mut app, fix) = fresh();
        assert_eq!(code(run(&mut app, &fix, &["mcp"])), 2);
        let (mut app, fix) = fresh();
        assert_eq!(
            code(run(
                &mut app,
                &fix,
                &["claim", "approve", "clm_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]
            )),
            1
        );
        let (mut app, fix) = fresh();
        assert_eq!(code(run(&mut app, &fix, &["ask", "missing"])), 0);
    }

    #[test]
    fn status_emits_catalog_without_leak() {
        let (mut app, fix) = fixture();
        setup_research(&mut app, &fix);
        let id = draft_id(&mut app, &fix, "Approved Catalog", "catalog body\n");
        approve_via_cli(&mut app, &fix, &id);
        draft_id(&mut app, &fix, "Draft Catalog", "draft body\n");
        run_ok(&mut app, &fix, &["reindex"]);
        let out = run_ok(&mut app, &fix, &["status"]);
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["schema_version"], 2);
        assert_eq!(parsed["catalog"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["catalog"][0]["id"], serde_json::json!(id));
    }

    #[test]
    fn claim_type_constant_matches_oracle() {
        assert_eq!(OKF_CLAIM_TYPE, "zbrain.claim");
        assert_eq!(CLAIM_BASIS_OWNER, "owner");
    }

    #[test]
    fn challenge_store_grant_persists_without_cli() {
        let (mut app, fix) = fixture();
        setup_research(&mut app, &fix);
        let id = draft_id(&mut app, &fix, "Direct Grant", "direct body\n");
        let store = ClaimStore::new(app.paths.clone());
        let prepared = store
            .prepare_challenge(
                "research",
                ChallengePrepare {
                    workspace: "research".to_string(),
                    operation: CHALLENGE_OPERATION_APPROVE.to_string(),
                    claim_id: id,
                    ..ChallengePrepare::default()
                },
            )
            .unwrap();
        let challenge_store = ChallengeStore::with_clock(app.paths.clone(), app.clock.clone());
        let granted = challenge_store
            .grant("research", &prepared.challenge.id)
            .unwrap();
        assert!(!granted.token.is_empty());
    }

    #[test]
    fn shell_word_quotes_one_shell_word() {
        for value in [
            "research",
            "",
            "two words",
            "it's",
            "$(touch x)",
            "a`b`",
            "--flag=1",
        ] {
            let quoted = shell_word(value);
            let out = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(format!("printf '%s' {quoted}"))
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(out.stdout).unwrap(), value, "{quoted}");
        }
        assert_eq!(shell_word("research"), "research");
    }
}
