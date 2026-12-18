//! The library pages: sidebar, claim list, reader and review details. Every
//! value that comes from a workspace is escaped here, and links are built
//! only to routes that answer for this viewer.

use std::fmt::Write as _;

use super::data::{
    read_source, source_name, Library, OntologyProposalReview, OntologyRelationshipGraph, Search,
    SubjectDirectory, Viewer,
};
use super::escape_html as esc;
use crate::claims::{Claim, ClaimSource, CLAIM_BASIS_EVIDENCE};
use crate::evidence::split_evidence_lines;

/// Lines of one source shown inside a claim, and on the source's own page.
const EXCERPT_LINES: usize = 40;
const OPENING_LINES: usize = 12;
const SOURCE_LINES: usize = 2000;
const SOURCE_BYTES: usize = 512 * 1024;

/// Everything one workspace page needs.
pub(super) struct View<'a> {
    pub viewer: &'a Viewer,
    pub library: &'a Library,
    pub query: &'a str,
    pub search: &'a Search,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Section {
    Claims,
    Drafts,
    Evidence,
    Ontology,
    Graph,
}

impl Section {
    /// Where the same section lives in another workspace, so the switcher
    /// keeps the reader on the tab they chose.
    fn path(self) -> &'static str {
        match self {
            Section::Claims | Section::Evidence => "",
            Section::Drafts => "drafts",
            Section::Ontology => "ontology",
            Section::Graph => "graph",
        }
    }
}

/// What a narrow screen shows first: it has room for one of the two.
#[derive(Clone, Copy, PartialEq)]
enum Focus {
    List,
    Document,
}

fn first_view(list_is_empty: bool) -> Focus {
    if list_is_empty {
        Focus::Document
    } else {
        Focus::List
    }
}

impl View<'_> {
    /// The claim list with the first claim open beside it.
    pub fn claims(&self) -> String {
        let listed = self.listed();
        if self.search_refused() {
            return self.shell(
                "Search is off",
                Section::Claims,
                Focus::Document,
                &self.claim_list(&listed, None, false),
                &self.search_off(),
            );
        }
        let document = match listed.first() {
            Some(claim) => self.claim_document(claim),
            None => self.nothing_listed(),
        };
        let open = listed.first().map(|claim| claim.id.as_str());
        self.shell(
            "Approved claims",
            Section::Claims,
            first_view(listed.is_empty()),
            &self.claim_list(&listed, open, false),
            &document,
        )
    }

    pub fn claim(&self, id: &str) -> Option<String> {
        let claim = self.library.claim(id)?;
        Some(self.shell(
            &claim.title,
            Section::Claims,
            Focus::Document,
            &self.claim_list(&self.listed(), Some(id), true),
            &self.claim_document(claim),
        ))
    }

    pub fn drafts(&self) -> String {
        let document = match self.library.drafts.first() {
            Some(draft) => self.draft_document(draft),
            None => state(
                "draft",
                "No drafts to review",
                "Drafts that an agent or a person writes show up here until the owner approves them.",
                &[],
            ),
        };
        let open = self.library.drafts.first().map(|draft| draft.id.as_str());
        self.shell(
            "Drafts",
            Section::Drafts,
            first_view(self.library.drafts.is_empty()),
            &self.draft_list(open, false),
            &document,
        )
    }

    pub fn draft(&self, id: &str) -> Option<String> {
        let draft = self.library.draft(id)?;
        Some(self.shell(
            &draft.title,
            Section::Drafts,
            Focus::Document,
            &self.draft_list(Some(id), true),
            &self.draft_document(draft),
        ))
    }

    /// A captured source, only while a verified claim cites it.
    pub fn evidence(&self, id: &str) -> Option<String> {
        let citations = self.library.citations(id);
        let (_, source) = *citations.first()?;
        let name = source_name(&source.title);
        Some(self.shell(
            name,
            Section::Evidence,
            Focus::Document,
            &self.claim_list(&self.listed(), None, true),
            &self.evidence_document(source, &citations),
        ))
    }

    /// The advisory subject directory. It is read-only navigation metadata,
    /// not evidence; counts only describe claims already visible in this reader.
    pub fn ontology(&self, directory: &SubjectDirectory) -> String {
        let mut list = String::from(
            "<section class=\"list\" aria-label=\"Ontology subjects\">\n<div class=\"list-head\"><h2>Subjects</h2><p>Advisory navigation metadata</p></div>\n",
        );
        if directory.subjects.is_empty() {
            list.push_str("<p class=\"list-empty\">No ontology subjects</p>\n");
        } else {
            list.push_str("<ul class=\"items\">\n");
            for subject in &directory.subjects {
                list.push_str(&item(
                    &format!("#subject-detail-{}", esc(&subject.slug)),
                    &subject.slug,
                    "",
                    &subject.slug,
                    &format!(
                        "{} · {}",
                        subject.kind,
                        count(
                            subject.approved_claim_count,
                            "approved claim",
                            "approved claims"
                        )
                    ),
                    "",
                ));
            }
            list.push_str("</ul>\n");
        }
        list.push_str("</section>\n");

        let mut document = String::from(
            "<main id=\"main\" class=\"doc\" tabindex=\"-1\">\n<article>\n<p class=\"kicker\">Ontology</p>\n<h1>Subject directory</h1>\n<p class=\"lead\">Subjects and aliases are advisory navigation metadata. They are not evidence and do not make a claim trusted.</p>\n",
        );
        let _ = writeln!(
            document,
            "<p><a href=\"{}/ontology/graph\">Relationship graph</a> · <a href=\"{}/ontology/proposals\">Proposal review</a></p>",
            self.base(),
            self.base(),
        );
        if !directory.index_fresh {
            document.push_str(
                "<p class=\"warn\">The ontology index is missing, stale or unavailable. Counts below are live reader counts, but graph navigation may be out of date. Run <code>zbrain reindex</code>.</p>\n",
            );
        }
        for problem in &directory.problems {
            let _ = writeln!(document, "<p class=\"warn\">{}</p>", esc(problem));
        }
        if directory.approved_claims_without_subject_count > 0 {
            let _ = writeln!(
                document,
                "<p class=\"hint\">{} have no resolved subject.</p>",
                count(
                    directory.approved_claims_without_subject_count,
                    "approved claim",
                    "approved claims"
                )
            );
        }
        if directory.subjects.is_empty() {
            document.push_str(&state(
                "graph",
                "No ontology subjects",
                if directory.registry_present {
                    "The registry has no valid subjects yet. Malformed entries are reported as warnings and never become trusted evidence."
                } else {
                    "This workspace has no ontology registry yet. Subjects are optional navigation metadata; claims remain trusted without them."
                },
                &[],
            ));
        } else {
            for subject in &directory.subjects {
                let aliases = if subject.aliases.is_empty() {
                    "None".to_string()
                } else {
                    subject
                        .aliases
                        .iter()
                        .map(|alias| esc(alias))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let part_of = subject
                    .part_of
                    .iter()
                    .map(|slug| esc(slug))
                    .collect::<Vec<_>>()
                    .join(", ");
                let depends_on = subject
                    .depends_on
                    .iter()
                    .map(|slug| esc(slug))
                    .collect::<Vec<_>>()
                    .join(", ");
                let detail_id = format!("subject-detail-{}", esc(&subject.slug));
                let _ = writeln!(
                    document,
                    "<section class=\"card\" id=\"{}\">\n<div class=\"card-head\"><div><strong>{}</strong><span>{} · {}</span></div></div>\n<div class=\"card-note\"><b>Aliases:</b> {}<br><b>Part of:</b> {}<br><b>Depends on:</b> {}</div>\n</section>",
                    detail_id,
                    esc(&subject.slug),
                    esc(&subject.kind),
                    count(
                        subject.approved_claim_count,
                        "approved claim",
                        "approved claims"
                    ),
                    aliases,
                    if part_of.is_empty() { "None".into() } else { part_of },
                    if depends_on.is_empty() {
                        "None".into()
                    } else {
                        depends_on
                    },
                );
            }
        }
        document.push_str("</article>\n</main>\n");
        self.shell(
            "Ontology subjects",
            Section::Ontology,
            Focus::Document,
            &list,
            &document,
        )
    }

    /// Advisory subject relationships. Unlike the provenance graph, this
    /// page never treats visual proximity or ontology edges as evidence.
    pub fn ontology_graph(&self, graph: &OntologyRelationshipGraph) -> String {
        let mut list = String::from(
            "<section class=\"list\" aria-label=\"Ontology graph subjects\">\n<div class=\"list-head\"><h2>Subjects</h2><p>Advisory relationships</p></div>\n",
        );
        if graph.subjects.is_empty() {
            list.push_str("<p class=\"list-empty\">No ontology subjects</p>\n");
        } else {
            list.push_str("<ul class=\"items\">\n");
            for subject in &graph.subjects {
                list.push_str(&item(
                    &format!("#subject-detail-{}", esc(&subject.slug)),
                    &subject.slug,
                    "",
                    &subject.slug,
                    &format!(
                        "{} · {}",
                        subject.kind,
                        count(subject.claims.len(), "visible claim", "visible claims")
                    ),
                    "",
                ));
            }
            list.push_str("</ul>\n");
        }
        list.push_str("</section>\n");

        let mut document = String::from(
            "<main id=\"main\" class=\"doc\" tabindex=\"-1\">\n<article>\n<p class=\"kicker\">Ontology</p>\n<h1>Relationship graph</h1>\n<p class=\"lead\">Subject relationships are advisory navigation metadata. Direction is shown explicitly; these edges are not evidence and do not make a claim trusted.</p>\n",
        );
        let _ = writeln!(
            document,
            "<p><a href=\"{}/ontology\">Subject directory</a> · <a href=\"{}/ontology/proposals\">Proposal review</a></p>",
            self.base(),
            self.base(),
        );
        for problem in &graph.problems {
            let _ = writeln!(document, "<p class=\"warn\">{}</p>", esc(problem));
        }
        if graph.subjects.is_empty() {
            document.push_str(&state(
                "graph",
                "No ontology relationships",
                if graph.registry_present {
                    "The registry has no valid subjects or relationships yet."
                } else {
                    "This workspace has no ontology registry yet. The evidence graph remains available separately."
                },
                &[],
            ));
        } else {
            document.push_str("<section class=\"card\"><div class=\"card-head\"><div><strong>Subject relationships</strong><span>directional advisory edges</span></div></div>\n");
            if graph.relationships.is_empty() {
                document.push_str(
                    "<div class=\"card-note\">No subject relationships are registered.</div>\n",
                );
            } else {
                document.push_str("<ul class=\"items relationship-edges\">\n");
                for edge in &graph.relationships {
                    let _ = writeln!(
                        document,
                        "<li class=\"edge-{}\"><code>{}</code> <strong>{}</strong> <span aria-label=\"points to\">→</span> <strong>{}</strong></li>",
                        esc(&edge.kind.replace('_', "-")),
                        esc(&edge.kind),
                        esc(&edge.source),
                        esc(&edge.target),
                    );
                }
                document.push_str("</ul>\n");
            }
            document.push_str("</section>\n");
            for subject in &graph.subjects {
                let detail_id = format!("subject-detail-{}", esc(&subject.slug));
                let _ = writeln!(
                    document,
                    "<section class=\"card\" id=\"{}\"><div class=\"card-head\"><div><strong>{}</strong><span>{} · {}</span></div></div>",
                    detail_id,
                    esc(&subject.slug),
                    esc(&subject.kind),
                    count(subject.claims.len(), "visible claim", "visible claims"),
                );
                if subject.claims.is_empty() {
                    document.push_str("<div class=\"card-note\">No visible verified claim is linked to this subject.</div>\n</section>\n");
                } else {
                    document.push_str("<div class=\"card-note\"><b>Visible verified claims:</b> ");
                    for (index, claim) in subject.claims.iter().enumerate() {
                        if index > 0 {
                            document.push(' ');
                        }
                        let _ = write!(
                            document,
                            "<a href=\"{}/claim/{}\">{}</a>",
                            self.base(),
                            esc(&claim.id),
                            esc(&claim.title),
                        );
                    }
                    document.push_str("</div>\n</section>\n");
                }
            }
        }
        document.push_str("</article>\n</main>\n");
        self.shell(
            "Ontology relationship graph",
            Section::Ontology,
            Focus::Document,
            &list,
            &document,
        )
    }

    /// Redacted local proposal review. This page is deliberately status and
    /// metadata only: owner approval, application and rollback remain CLI-only.
    pub fn ontology_proposals(&self, review: &OntologyProposalReview) -> String {
        let mut list = String::from(
            "<section class=\"list\" aria-label=\"Ontology proposals\">\n<div class=\"list-head\"><h2>Proposals</h2><p>Read-only local review</p></div>\n",
        );
        if review.proposals.is_empty() {
            list.push_str("<p class=\"list-empty\">No ontology proposals</p>\n");
        } else {
            list.push_str("<ul class=\"items\">\n");
            for proposal in &review.proposals {
                let status = if proposal.stale {
                    "stale"
                } else {
                    proposal.status.as_str()
                };
                list.push_str(&item(
                    &format!("#proposal-detail-{}", esc(&proposal.id)),
                    &proposal.id,
                    "",
                    &proposal.id,
                    &format!("{} · {}", status, proposal.updated_at),
                    "",
                ));
            }
            list.push_str("</ul>\n");
        }
        list.push_str("</section>\n");

        let mut document = String::from(
            "<main id=\"main\" class=\"doc\" tabindex=\"-1\">\n<article>\n<p class=\"kicker\">Ontology</p>\n<h1>Proposal review</h1>\n<p class=\"lead\">Proposal metadata, semantic diffs, conflicts, status, digests and timestamps are shown locally. This reader has no mutation controls and never renders revision byte payloads, trusted claim bodies or evidence content.</p>\n",
        );
        let _ = writeln!(
            document,
            "<p><a href=\"{}/ontology\">Subject directory</a> · <a href=\"{}/ontology/graph\">Relationship graph</a></p>",
            self.base(),
            self.base(),
        );
        if !review.base_digest_available {
            document.push_str("<p class=\"warn\">The current proposal base digest is unavailable, so staleness cannot be recomputed. Stored status is still shown.</p>\n");
        }
        if review.proposals.is_empty() {
            document.push_str(&state(
                "draft",
                "No ontology proposals",
                "Structured proposals staged through MCP appear here for local inspection. Owner review and application remain command-line actions.",
                &[],
            ));
        } else {
            for proposal in &review.proposals {
                let detail_id = format!("proposal-detail-{}", esc(&proposal.id));
                let shown_status = if proposal.stale {
                    format!("{} · stale", proposal.status)
                } else {
                    proposal.status.clone()
                };
                let _ = writeln!(
                    document,
                    "<section class=\"card\" id=\"{}\"><div class=\"card-head\"><div><strong>{}</strong><span>{}</span></div></div>\n<div class=\"card-note\"><b>Status:</b> {}<br><b>Digest:</b> <code>{}</code><br><b>Base digest:</b> <code>{}</code><br><b>Created:</b> {}<br><b>Updated:</b> {}<br><b>Source:</b> agent {}, campaign {}, batch {}, {}</div>",
                    detail_id,
                    esc(&proposal.id),
                    esc(&shown_status),
                    esc(&shown_status),
                    esc(&proposal.digest),
                    esc(&proposal.base_digest),
                    esc(&proposal.created_at),
                    esc(&proposal.updated_at),
                    esc(if proposal.source_agent.is_empty() { "unknown" } else { &proposal.source_agent }),
                    esc(if proposal.source_campaign_id.is_empty() { "none" } else { &proposal.source_campaign_id }),
                    esc(if proposal.source_batch_id.is_empty() { "none" } else { &proposal.source_batch_id }),
                    count(proposal.source_claim_count, "source claim", "source claims"),
                );
                document.push_str("<h3>Semantic changes</h3>\n");
                if proposal.changes.is_empty() {
                    document.push_str("<p class=\"hint\">No effective semantic changes.</p>\n");
                } else {
                    document.push_str("<ul>\n");
                    for change in &proposal.changes {
                        let mut text = format!("{} {}", change.operation, change.subject);
                        if !change.field.is_empty() {
                            text.push_str(&format!(" {}={}", change.field, change.value));
                        }
                        if !change.claim_id.is_empty() {
                            text.push_str(&format!(" claim {}", change.claim_id));
                        }
                        let _ = writeln!(document, "<li>{}</li>", esc(&text));
                    }
                    document.push_str("</ul>\n");
                }
                if !proposal.noops.is_empty() {
                    document.push_str("<h3>No-ops</h3>\n<ul>\n");
                    for change in &proposal.noops {
                        let mut text = format!("{} {}", change.operation, change.subject);
                        if !change.field.is_empty() {
                            text.push_str(&format!(" {}={}", change.field, change.value));
                        }
                        if !change.claim_id.is_empty() {
                            text.push_str(&format!(" claim {}", change.claim_id));
                        }
                        let _ = writeln!(document, "<li>{}</li>", esc(&text));
                    }
                    document.push_str("</ul>\n");
                }
                document.push_str("<h3>Staged conflicts and validation issues</h3>\n");
                if proposal.issues.is_empty() {
                    document.push_str(
                        "<p class=\"hint\">No recorded conflicts or validation issues.</p>\n",
                    );
                } else {
                    document.push_str("<ul>\n");
                    for issue in &proposal.issues {
                        let _ = writeln!(
                            document,
                            "<li><code>{}</code> {}: {}</li>",
                            esc(&issue.code),
                            esc(&issue.target),
                            esc(&issue.message),
                        );
                    }
                    document.push_str("</ul>\n");
                }
                if matches!(proposal.status.as_str(), "pending" | "approved") {
                    document.push_str("<h3>Current conflicts and validation issues</h3>\n");
                    if !proposal.current_preview_available {
                        document.push_str("<p class=\"warn\">The semantic diff cannot be recomputed against the current workspace state.</p>\n");
                    } else if proposal.current_issues.is_empty() {
                        document.push_str(
                            "<p class=\"hint\">No current conflicts or validation issues.</p>\n",
                        );
                    } else {
                        document.push_str("<ul>\n");
                        for issue in &proposal.current_issues {
                            let _ = writeln!(
                                document,
                                "<li><code>{}</code> {}: {}</li>",
                                esc(&issue.code),
                                esc(&issue.target),
                                esc(&issue.message),
                            );
                        }
                        document.push_str("</ul>\n");
                    }
                }
                document.push_str("<h3>History</h3>\n");
                if proposal.transitions.is_empty() {
                    document.push_str("<p class=\"hint\">No owner transitions recorded; the proposal is still at its staged state.</p>\n");
                } else {
                    document.push_str("<ul>\n");
                    for transition in &proposal.transitions {
                        let _ = writeln!(
                            document,
                            "<li>{} → {} at {} by {}</li>",
                            esc(&transition.from),
                            esc(&transition.to),
                            esc(&transition.at),
                            esc(&transition.by),
                        );
                    }
                    document.push_str("</ul>\n");
                }
                if !proposal.revision_targets.is_empty() {
                    document.push_str("<h3>Recorded revision digests</h3>\n<ul>\n");
                    for (path, before, after) in &proposal.revision_targets {
                        let _ = writeln!(
                            document,
                            "<li>{} before <code>{}</code> after <code>{}</code></li>",
                            esc(path),
                            esc(before),
                            esc(after),
                        );
                    }
                    document.push_str("</ul>\n");
                }
                document.push_str("</section>\n");
            }
        }
        document.push_str("</article>\n</main>\n");
        self.shell(
            "Ontology proposal review",
            Section::Ontology,
            Focus::Document,
            &list,
            &document,
        )
    }

    pub fn missing(&self) -> String {
        self.shell(
            "Not found",
            Section::Claims,
            Focus::Document,
            &self.claim_list(&self.listed(), None, true),
            &state(
                "search",
                "There is nothing to show here",
                "The address may be wrong, or the claim is no longer trusted: it can be revoked, superseded, expired or changed since its approval.",
                &[],
            ),
        )
    }

    /// Claims in list order: by tier, or by rank while a search is active.
    fn listed(&self) -> Vec<&Claim> {
        match self.search {
            Search::Hits(ids) => ids.iter().filter_map(|id| self.library.claim(id)).collect(),
            Search::NoTerms => Vec::new(),
            Search::Idle | Search::Unavailable => self.library.claims.iter().collect(),
        }
    }

    /// A search was asked for, and no fresh index can answer it.
    fn search_refused(&self) -> bool {
        matches!(self.search, Search::Unavailable) && !self.query.is_empty()
    }

    pub fn base(&self) -> String {
        format!("/w/{}", esc(&self.library.workspace))
    }

    /// Link to a claim. The active search stays in the address, so moving
    /// between results keeps the result list. The fragment is the list item,
    /// so a long list opens where the reader left it.
    fn claim_href(&self, id: &str) -> String {
        let mut href = format!("{}/claim/{}", self.base(), esc(id));
        if !self.query.is_empty() {
            let _ = write!(href, "?q={}", url_encode(self.query));
        }
        let _ = write!(href, "#{}", item_id(id));
        href
    }

    fn reindex(&self) -> String {
        format!("zbrain reindex --workspace {}", self.library.workspace)
    }

    fn doctor(&self) -> String {
        format!("zbrain doctor --workspace {}", self.library.workspace)
    }

    fn nothing_listed(&self) -> String {
        match self.search {
            Search::NoTerms => state(
                "search",
                "Use a word or a number",
                "This search has no term to look up. Search matches whole words in titles, descriptions, tags and claim text.",
                &[],
            ),
            Search::Hits(_) => state(
                "search",
                "No approved claim matches",
                "Try another word. Only approved claims are searched, so a draft or a source with this text is not listed, and this search is not recorded as a gap.",
                &[],
            ),
            _ if self.library.rejected > 0 => state(
                "warning",
                "No approved claim can be shown",
                &format!(
                    "{} failed verification, so this workspace may hold claims that are not listed. Run zbrain doctor to see what is wrong.",
                    count(self.library.rejected, "file", "files"),
                ),
                &[&self.doctor()],
            ),
            _ if self.library.expired > 0 => state(
                "claim",
                "No approved claim is current",
                &format!(
                    "{} hidden. An expired claim is no longer trusted until the owner approves a replacement.",
                    count(self.library.expired, "expired claim is", "expired claims are"),
                ),
                &[],
            ),
            _ => state(
                "claim",
                "No approved claims yet",
                "This workspace has nothing to trust so far. Write a draft from the command line, then approve it as the owner.",
                &["zbrain claim draft --help", "zbrain claim approve --help"],
            ),
        }
    }

    fn search_off(&self) -> String {
        state(
            "warning",
            "Search is off",
            "The search index is missing, damaged or older than the claims, so results could be wrong. Every approved claim can still be read. Rebuild the index to search again. If search stays off, run zbrain doctor to see why.",
            &[&self.reindex()],
        )
        .replace(
            "</main>",
            &format!("<p><a class=\"action\" href=\"{}/\">Browse all claims</a></p>\n</main>", self.base()),
        )
    }

    fn shell(
        &self,
        title: &str,
        section: Section,
        focus: Focus,
        list: &str,
        document: &str,
    ) -> String {
        let focus = match focus {
            Focus::List => "show-list",
            Focus::Document => "show-document",
        };
        let section_class = if section == Section::Drafts {
            " in-drafts"
        } else {
            ""
        };
        format!(
            "{}<body class=\"{focus}{section_class}\">\n<a class=\"skip\" href=\"#main\">Skip to content</a>\n{}{}{}<div class=\"frame\">\n{list}{document}</div>\n</body>\n</html>\n",
            head(title, "style.css"),
            self.header(section),
            self.tabs(section),
            self.health(),
        )
    }

    fn header(&self, section: Section) -> String {
        let base = self.base();
        let off = matches!(self.search, Search::Unavailable);
        let field = if off {
            "<input id=\"q\" type=\"search\" name=\"q\" placeholder=\"Search is off\" disabled aria-describedby=\"index-state\">".to_string()
        } else {
            format!(
                "<input id=\"q\" type=\"search\" name=\"q\" value=\"{}\" placeholder=\"Search claims\" autocomplete=\"off\" spellcheck=\"false\">",
                esc(self.query)
            )
        };
        format!(
            "<header class=\"top\">\n{BRAND}\n{}<form class=\"search\" role=\"search\" action=\"{base}/\" method=\"get\">{}<label class=\"sr\" for=\"q\">Search claims</label>{field}</form>\n<p class=\"read-only\" title=\"This viewer cannot change anything\">{}<span>Read only</span></p>\n</header>\n",
            switcher(self.viewer, Some(&self.library.workspace), section.path()),
            icon("search"),
            icon("lock"),
        )
    }

    /// The sections of one workspace as a row of links. Each tab is a real
    /// address, so the row works without a script and the current one is
    /// marked with `aria-current`.
    pub(super) fn tabs(&self, section: Section) -> String {
        let base = self.base();
        let here = |on: bool| if on { " aria-current=\"page\"" } else { "" };
        format!(
            "<nav class=\"tabs\" aria-label=\"Library sections\">\n<ul>\n<li><a href=\"{base}/\"{}>{}<span>Approved claims</span><b>{}</b></a></li>\n<li><a href=\"{base}/drafts\"{}>{}<span>Drafts</span><b>{}</b></a></li>\n<li><a href=\"{base}/ontology\"{}>{}<span>Ontology</span></a></li>\n<li><a href=\"{base}/graph\"{}>{}<span>Graph</span></a></li>\n</ul>\n</nav>\n",
            here(section == Section::Claims),
            icon("claim"),
            self.library.claims.len(),
            here(section == Section::Drafts),
            icon("draft"),
            self.library.drafts.len(),
            here(section == Section::Ontology),
            icon("graph"),
            here(section == Section::Graph),
            icon("graph"),
        )
    }

    /// Index state and anything held back from the list, with the command
    /// that explains or repairs it.
    fn health(&self) -> String {
        let mut out =
            String::from("<div class=\"health\" aria-label=\"Index state\" role=\"group\">\n");
        if matches!(self.search, Search::Unavailable) {
            let _ = writeln!(
                out,
                "<p class=\"warn\" id=\"index-state\">{}Search is off</p>\n<p>The index cannot be used. Reading still works.</p>\n<code>{}</code>",
                icon("warning"),
                esc(&self.reindex()),
            );
        } else {
            let _ = writeln!(
                out,
                "<p class=\"good\" id=\"index-state\">{}Search is up to date</p>",
                icon("check")
            );
        }
        if self.library.expired > 0 {
            let _ = writeln!(
                out,
                "<p>{} hidden. An expired claim is no longer trusted.</p>",
                count(self.library.expired, "expired claim", "expired claims"),
            );
        }
        if self.library.rejected > 0 {
            let _ = writeln!(
                out,
                "<p class=\"bad\">{}{} failed verification</p>\n<p>Damaged, changed since approval, or not a claim. Left out of every page, the graph and search.</p>\n<code>{}</code>",
                icon("warning"),
                count(self.library.rejected, "file", "files"),
                esc(&self.doctor()),
            );
        }
        out.push_str("</div>\n");
        out
    }

    fn claim_list(&self, claims: &[&Claim], open: Option<&str>, opened: bool) -> String {
        let searching = !self.query.is_empty() && !self.search_refused();
        let mut out = String::from("<section class=\"list\" aria-label=\"Claims\">\n");
        if searching {
            let _ = writeln!(
                out,
                "<div class=\"list-head\"><h2>{} for “{}”</h2><a href=\"{}/\">Clear search</a></div>",
                count(claims.len(), "result", "results"),
                esc(self.query),
                self.base(),
            );
            out.push_str("<ol class=\"items\">\n");
            for claim in claims {
                out.push_str(&self.claim_item(claim, open, opened));
            }
            out.push_str("</ol>\n");
        } else {
            for tier in claims.chunk_by(|a, b| a.tier == b.tier) {
                let _ = writeln!(
                    out,
                    "<details class=\"group\" open><summary>{}<span>{}</span><b>{}</b></summary>\n<ul class=\"items\">",
                    icon("chevron"),
                    esc(&tier_name(&tier[0].tier)),
                    tier.len(),
                );
                for claim in tier {
                    out.push_str(&self.claim_item(claim, open, opened));
                }
                out.push_str("</ul></details>\n");
            }
            if claims.is_empty() {
                out.push_str("<p class=\"list-empty\">No approved claims</p>\n");
            }
        }
        out.push_str("</section>\n");
        out
    }

    fn claim_item(&self, claim: &Claim, open: Option<&str>, opened: bool) -> String {
        let conflict = if self.library.conflicts(claim).is_empty() {
            String::new()
        } else {
            format!(
                "<em class=\"flag\">{}Unresolved conflict</em>",
                icon("conflict")
            )
        };
        item(
            &self.claim_href(&claim.id),
            &claim.id,
            current(open == Some(claim.id.as_str()), opened),
            &claim.title,
            &summary(claim),
            &conflict,
        )
    }

    fn draft_list(&self, open: Option<&str>, opened: bool) -> String {
        let mut out = format!(
            "<section class=\"list\" aria-label=\"Drafts\">\n<div class=\"list-head\"><h2>{}</h2><p>Not approved. Do not rely on anything here.</p></div>\n<ul class=\"items\">\n",
            count(self.library.drafts.len(), "draft", "drafts"),
        );
        for draft in &self.library.drafts {
            out.push_str(&item(
                &format!(
                    "{}/drafts/{}#{}",
                    self.base(),
                    esc(&draft.id),
                    item_id(&draft.id)
                ),
                &draft.id,
                current(open == Some(draft.id.as_str()), opened),
                &draft.title,
                &summary(draft),
                &format!("<em class=\"flag\">{}Not approved</em>", icon("draft")),
            ));
        }
        out.push_str("</ul>\n");
        out.push_str("</section>\n");
        out
    }

    fn claim_document(&self, claim: &Claim) -> String {
        let mut out = format!(
            "<main id=\"main\" class=\"doc\" tabindex=\"-1\">\n<a class=\"back\" href=\"{}/{}\">{}All claims</a>\n<article>\n<p class=\"kicker\">{}</p>\n<h1>{}</h1>\n",
            self.base(),
            if self.query.is_empty() {
                String::new()
            } else {
                format!("?q={}", url_encode(self.query))
            },
            icon("back"),
            esc(&tier_name(&claim.tier)),
            esc(&claim.title),
        );
        if !claim.description.is_empty() {
            let _ = writeln!(out, "<p class=\"lead\">{}</p>", esc(&claim.description));
        }
        out.push_str(&self.conflict_notice(claim));
        let _ = writeln!(
            out,
            "<div class=\"prose\">\n{}</div>",
            markdown(&claim.body, &claim.title)
        );
        if !claim.sources.is_empty() {
            out.push_str("<section aria-labelledby=\"sources\">\n<h2 id=\"sources\">Sources</h2>\n<p class=\"hint\">Copied when the source was added, and unchanged since the claim was approved.</p>\n");
            for source in &claim.sources {
                out.push_str(&self.source_card(source));
            }
            out.push_str("</section>\n");
        }
        out.push_str(&self.related(claim));
        out.push_str("</article>\n</main>\n");
        out.push_str(&self.review(claim));
        out
    }

    fn conflict_notice(&self, claim: &Claim) -> String {
        let others = self.library.conflicts(claim);
        if others.is_empty() {
            return String::new();
        }
        let names: Vec<String> = others
            .iter()
            .map(|other| self.name_or_note(&other.id))
            .collect();
        format!(
            "<div class=\"notice conflict\" role=\"note\">{}<div><h2>This claim conflicts with another one</h2><p>Both are approved and say different things, so <code>zbrain ask</code> answers “blocked” until the owner supersedes or revokes one of them.</p><p class=\"chips\">{}</p></div></div>\n",
            icon("conflict"),
            names.join(" "),
        )
    }

    /// A link to a trusted claim, or plain text for one that is not.
    fn name_or_note(&self, id: &str) -> String {
        match self.library.claim(id) {
            Some(claim) => format!(
                "<a class=\"chip\" href=\"{}\">{}</a>",
                self.claim_href(id),
                esc(&claim.title)
            ),
            None => format!(
                "<span class=\"chip off\"><code>{}</code> not trusted now</span>",
                esc(id)
            ),
        }
    }

    fn related(&self, claim: &Claim) -> String {
        let supports = self.library.supported_by_this(claim);
        if claim.supporting_claim_ids.is_empty() && supports.is_empty() {
            return String::new();
        }
        let mut out = String::from(
            "<section aria-labelledby=\"related\">\n<h2 id=\"related\">Connections</h2>\n",
        );
        if !claim.supporting_claim_ids.is_empty() {
            out.push_str("<h3>Rests on</h3>\n<p class=\"chips\">");
            for id in &claim.supporting_claim_ids {
                out.push_str(&self.name_or_note(id));
            }
            out.push_str("</p>\n");
        }
        if !supports.is_empty() {
            out.push_str("<h3>Supports</h3>\n<p class=\"chips\">");
            for other in supports {
                out.push_str(&self.name_or_note(&other.id));
            }
            out.push_str("</p>\n");
        }
        let _ = writeln!(
            out,
            "<p><a class=\"action\" href=\"{}/graph#{}\">{}Show in graph</a></p>\n</section>",
            self.base(),
            esc(&claim.id),
            icon("graph"),
        );
        out
    }

    fn source_card(&self, source: &ClaimSource) -> String {
        let href = format!("{}/evidence/{}", self.base(), esc(&source.id));
        let mut out = format!(
            "<div class=\"card\">\n<div class=\"card-head\"><div><strong>{}</strong><span>{}</span></div><a href=\"{href}\">Open source</a></div>\n",
            esc(source_name(&source.title)),
            esc(&source.title),
        );
        match read_source(self.viewer, &self.library.workspace, source) {
            Ok(verified) => match std::str::from_utf8(&verified.raw) {
                Ok(text) => {
                    let lines = text_lines(text);
                    if source.spans.is_empty() {
                        let _ = writeln!(
                            out,
                            "<p class=\"range\">{}</p>",
                            if lines.len() > OPENING_LINES {
                                "Opening lines. The claim cites the whole source."
                            } else {
                                "The claim cites the whole source."
                            }
                        );
                        out.push_str(&code(&lines, 1, OPENING_LINES, &[]));
                    }
                    for span in &source.spans {
                        let start = span.start_line.max(1) as usize;
                        let end = (span.end_line.max(0) as usize).min(lines.len());
                        let quoted = lines.get(start - 1..end).unwrap_or(&[]);
                        let _ = writeln!(
                            out,
                            "<p class=\"range\">{}{}</p>",
                            line_range(span.start_line, span.end_line),
                            if quoted.len() > EXCERPT_LINES {
                                format!(", first {EXCERPT_LINES} shown")
                            } else {
                                String::new()
                            },
                        );
                        out.push_str(&code(quoted, start, EXCERPT_LINES, &[]));
                    }
                }
                Err(_) => out.push_str(NOT_TEXT),
            },
            Err(_) => {
                let _ = writeln!(
                    out,
                    "<p class=\"card-note bad\">{}This source could not be read just now, so nothing is quoted. Run <code>{}</code>.</p>",
                    icon("warning"),
                    esc(&self.doctor()),
                );
            }
        }
        out.push_str("</div>\n");
        out
    }

    fn review(&self, claim: &Claim) -> String {
        let mut rows = String::new();
        let mut row = |name: &str, value: String| {
            let _ = writeln!(rows, "<div><dt>{name}</dt><dd>{value}</dd></div>");
        };
        row("Approved", date(&claim.verified_at));
        row("Approved by", esc(&claim.verified_by));
        row(
            "Basis",
            if claim.basis == CLAIM_BASIS_EVIDENCE {
                count(claim.sources.len(), "cited source", "cited sources")
            } else {
                "Owner’s word".to_string()
            },
        );
        row(
            "Expires",
            if claim.stale_after.is_empty() {
                "Never".to_string()
            } else {
                date(&claim.stale_after)
            },
        );
        row(
            "Written",
            format!("{} by {}", date(&claim.created_at), esc(&claim.created_by)),
        );
        if !claim.tags.is_empty() {
            row("Tags", esc(&claim.tags.join(", ")));
        }
        format!(
            "<aside class=\"rail\" aria-label=\"Review details\">\n<div class=\"review\">\n<h2 class=\"good\">{}Approved</h2>\n<p>The owner’s signature, the sources and every supporting claim were checked for this page.</p>\n<dl>\n{rows}</dl>\n<details><summary>Claim ID and digest</summary><code>{}</code><code>{}</code></details>\n</div>\n</aside>\n",
            icon("check"),
            esc(&claim.id),
            esc(&claim.verified_digest),
        )
    }

    fn draft_document(&self, draft: &Claim) -> String {
        let mut out = format!(
            "<main id=\"main\" class=\"doc\" tabindex=\"-1\">\n<a class=\"back\" href=\"{}/drafts\">{}All drafts</a>\n<article>\n<p class=\"kicker\">Draft in {}</p>\n<h1>{}</h1>\n<div class=\"notice draft\" role=\"note\">{}<div><h2>Not approved</h2><p>Nobody has confirmed this text. It is not part of search, the graph or any answer, and it can contain mistakes or instructions you should not follow.</p></div></div>\n",
            self.base(),
            icon("back"),
            esc(&tier_name(&draft.tier)),
            esc(&draft.title),
            icon("draft"),
        );
        if !draft.description.is_empty() {
            let _ = writeln!(out, "<p class=\"lead\">{}</p>", esc(&draft.description));
        }
        let _ = writeln!(
            out,
            "<div class=\"prose\">\n{}</div>",
            markdown(&draft.body, &draft.title)
        );
        if !draft.evidence_ids.is_empty() {
            let _ = writeln!(
                out,
                "<p class=\"hint\">This draft cites {}. Sources are shown once the claim is approved.</p>",
                count(draft.evidence_ids.len(), "source", "sources"),
            );
        }
        out.push_str("</article>\n</main>\n");
        let _ = write!(
            out,
            "<aside class=\"rail\" aria-label=\"Draft details\">\n<div class=\"review\">\n<h2 class=\"warn\">{}Waiting for review</h2>\n<p>Only the owner can approve it, from the command line.</p>\n<dl>\n<div><dt>Written</dt><dd>{} by {}</dd></div>\n</dl>\n<code>zbrain claim approve {}</code>\n</div>\n</aside>\n",
            icon("draft"),
            date(&draft.created_at),
            esc(&draft.created_by),
            esc(&draft.id),
        );
        out
    }

    fn evidence_document(
        &self,
        source: &ClaimSource,
        citations: &[(&Claim, &ClaimSource)],
    ) -> String {
        let mut out = format!(
            "<main id=\"main\" class=\"doc\" tabindex=\"-1\">\n<a class=\"back\" href=\"{}/\">{}All claims</a>\n<article>\n<p class=\"kicker\">Source</p>\n<h1>{}</h1>\n<p class=\"lead origin\">{}</p>\n",
            self.base(),
            icon("back"),
            esc(source_name(&source.title)),
            esc(&source.title),
        );
        out.push_str("<h2>Cited by</h2>\n<p class=\"chips\">");
        for (claim, _) in citations {
            out.push_str(&self.name_or_note(&claim.id));
        }
        out.push_str("</p>\n");
        let verified = match read_source(self.viewer, &self.library.workspace, source) {
            Ok(verified) => verified,
            Err(_) => {
                out.push_str(&format!(
                    "<div class=\"notice error\" role=\"alert\">{}<div><h2>This source could not be read</h2><p>The file is missing or changed while the page was loading, so nothing is shown.</p><code>{}</code></div></div>\n</article>\n</main>\n",
                    icon("warning"),
                    esc(&self.doctor()),
                ));
                return out;
            }
        };
        out.push_str("<h2>Captured text</h2>\n<p class=\"hint\">A copy of the source as it was on the capture date. Only the claims above are approved, not the rest of this text.</p>\n<div class=\"card\">\n");
        match std::str::from_utf8(&verified.raw) {
            Ok(text) => {
                let mut shown = text.len().min(SOURCE_BYTES);
                while !text.is_char_boundary(shown) {
                    shown -= 1;
                }
                let lines = text_lines(&text[..shown]);
                let cited: Vec<(usize, usize)> = citations
                    .iter()
                    .flat_map(|(_, source)| &source.spans)
                    .map(|span| {
                        (
                            span.start_line.max(0) as usize,
                            span.end_line.max(0) as usize,
                        )
                    })
                    .collect();
                let cut = shown < text.len() || lines.len() > SOURCE_LINES;
                let _ = writeln!(
                    out,
                    "<p class=\"range\">{}{}</p>",
                    if cited.is_empty() {
                        "Full text"
                    } else {
                        "Full text, cited lines marked"
                    },
                    if cut {
                        ". This file is long, so only the start is shown."
                    } else {
                        ""
                    },
                );
                out.push_str(&code(&lines, 1, SOURCE_LINES, &cited));
            }
            Err(_) => out.push_str(NOT_TEXT),
        }
        let evidence = &verified.evidence;
        let _ = write!(
            out,
            "</div>\n</article>\n</main>\n<aside class=\"rail\" aria-label=\"Source details\">\n<div class=\"review\">\n<h2 class=\"good\">{}Unchanged since capture</h2>\n<dl>\n<div><dt>Captured</dt><dd>{}</dd></div>\n<div><dt>Type</dt><dd>{}</dd></div>\n<div><dt>Size</dt><dd>{} bytes</dd></div>\n</dl>\n<details><summary>Source ID and hash</summary><code>{}</code><code>{}</code></details>\n</div>\n</aside>\n",
            icon("check"),
            date(&evidence.captured_at),
            esc(&evidence.media_type),
            evidence.byte_length,
            esc(&evidence.id),
            esc(&evidence.sha256),
        );
        out
    }
}

pub(super) const BRAND: &str = "<a class=\"brand\" href=\"/\"><svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M5 5h14L5 19h14\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linejoin=\"round\" stroke-linecap=\"round\"/><circle cx=\"5\" cy=\"5\" r=\"2.6\" fill=\"currentColor\"/><circle cx=\"19\" cy=\"19\" r=\"2.6\" fill=\"currentColor\"/></svg>zbrain</a>";

const NOT_TEXT: &str = "<p class=\"card-note\">This source is not plain text, so it is not shown here. Its bytes still match the approved claim.</p>\n";

pub(super) fn head(title: &str, stylesheet: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{} | zbrain viewer</title>\n<link rel=\"icon\" href=\"/icon.svg\" type=\"image/svg+xml\">\n<link rel=\"stylesheet\" href=\"/{stylesheet}\">\n",
        esc(title)
    ) + "</head>\n"
}

/// A page for when there is no readable workspace to build the shell from.
fn bare(viewer: &Viewer, title: &str, document: &str) -> String {
    format!(
        "{}<body class=\"show-document bare\">\n<header class=\"top\">\n{BRAND}\n{}<p class=\"read-only\">{}<span>Read only</span></p>\n</header>\n<div class=\"frame\">\n{document}</div>\n</body>\n</html>\n",
        head(title, "style.css"),
        switcher(viewer, None, ""),
        icon("lock"),
    )
}

/// The workspace switcher. It lists exactly the workspaces this viewer was
/// started with, and nothing else on disk: the server answers no other. With
/// one workspace it says how to start the viewer with more.
pub(super) fn switcher(viewer: &Viewer, current: Option<&str>, section: &str) -> String {
    let names = viewer.allowed();
    let mut out = String::from(
        "<nav class=\"switcher\" aria-label=\"Workspaces\">\n<span class=\"switcher-label\">Workspace</span>\n",
    );
    if names.is_empty() {
        out.push_str("<p class=\"switcher-none\">None open</p>\n</nav>\n");
        return out;
    }
    out.push_str("<ul>\n");
    for name in names {
        let _ = writeln!(
            out,
            "<li><a href=\"/w/{0}/{section}\"{1}>{2}<span>{0}</span></a></li>",
            esc(name),
            if current == Some(name.as_str()) {
                " aria-current=\"true\""
            } else {
                ""
            },
            icon("workspace"),
        );
    }
    out.push_str("</ul>\n");
    if let [only] = names {
        let _ = writeln!(
            out,
            "<details class=\"switcher-add\"><summary>Add a workspace</summary><div class=\"switcher-help\"><p>This viewer opens only the workspaces it was started with. To switch between more, stop it and start it again with each one:</p><code>zbrain view --workspace {} --workspace &lt;other&gt;</code></div></details>",
            esc(only),
        );
    }
    out.push_str("</nav>\n");
    out
}

pub(super) fn not_found(viewer: &Viewer) -> String {
    bare(
        viewer,
        "Not found",
        &state(
            "search",
            "This workspace is not open here",
            "The viewer shows only the workspaces it was started with. Close it and start it again to choose others.",
            &["zbrain view --workspace <name>"],
        ),
    )
}

pub(super) fn no_workspace(viewer: &Viewer) -> String {
    bare(
        viewer,
        "Set up",
        &state(
            "workspace",
            "Create a workspace first",
            "A workspace keeps one body of knowledge apart from the others. Create one, then start the viewer again.",
            &["zbrain workspace create <name>", "zbrain view"],
        ),
    )
}

pub(super) fn unreadable(viewer: &Viewer, workspace: Option<&str>) -> String {
    let command = match workspace {
        Some(name) => format!("zbrain doctor --workspace {name}"),
        None => "zbrain doctor".to_string(),
    };
    bare(
        viewer,
        "Could not read the workspace",
        &state(
            "warning",
            "The workspace could not be read",
            "No claims are shown, because it is not certain which of them can be trusted. This does not mean the workspace is empty. The command below names the cause.",
            &[&command],
        ),
    )
}

/// An empty or failed view: what happened, and the command that moves on.
fn state(glyph: &str, title: &str, text: &str, commands: &[&str]) -> String {
    let mut out = format!(
        "<main id=\"main\" class=\"doc state\" tabindex=\"-1\">\n<div class=\"state-mark\">{}</div>\n<h1>{title}</h1>\n<p>{}</p>\n",
        icon(glyph),
        esc(text),
    );
    if !commands.is_empty() {
        out.push_str("<pre class=\"commands\">");
        for command in commands {
            let _ = writeln!(out, "{}", esc(command));
        }
        out.push_str("</pre>\n");
    }
    out.push_str("</main>\n");
    out
}

/// `aria-current` is for the document that was asked for; the first one,
/// opened because there is room for it, is only marked on a wide screen.
fn current(open: bool, opened: bool) -> &'static str {
    match (open, opened) {
        (false, _) => "",
        (true, true) => " aria-current=\"page\"",
        (true, false) => " class=\"first\" aria-current=\"true\"",
    }
}

fn item_id(id: &str) -> String {
    format!("in-list-{}", esc(id))
}

fn item(href: &str, id: &str, current: &str, title: &str, text: &str, flag: &str) -> String {
    format!(
        "<li id=\"{}\"><a href=\"{href}\"{current}><strong>{}</strong><span>{}</span>{flag}</a></li>\n",
        item_id(id),
        esc(title),
        esc(text),
    )
}

/// One line for the list: the description, or the first words of the body.
pub(super) fn summary(claim: &Claim) -> String {
    let text = if claim.description.is_empty() {
        claim
            .body
            .lines()
            .map(|line| line.trim_start_matches(['#', '-', '*', '>', ' ']))
            .find(|line| !line.is_empty() && *line != claim.title)
            .unwrap_or("")
    } else {
        &claim.description
    };
    let mut short: String = text.chars().take(140).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short
}

pub(super) fn tier_name(tier: &str) -> String {
    match tier {
        "axioms" => "Axioms".into(),
        "mental-models" => "Mental models".into(),
        "projects" => "Projects".into(),
        "decisions" => "Decisions".into(),
        other => other.into(),
    }
}

pub(super) fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn line_range(start: i64, end: i64) -> String {
    if start == end {
        format!("Line {start}")
    } else {
        format!("Lines {start} to {end}")
    }
}

/// `5 May 2026`, with the exact value in `datetime`; unparseable text is
/// shown as it is.
pub(super) fn date(value: &str) -> String {
    match chrono::DateTime::parse_from_rfc3339(value) {
        Ok(at) => format!(
            "<time datetime=\"{}\">{}</time>",
            esc(value),
            at.format("%-d %b %Y")
        ),
        Err(_) => esc(value),
    }
}

fn text_lines(text: &str) -> Vec<&str> {
    split_evidence_lines(text.as_bytes())
        .into_iter()
        .map(|line| {
            let line = std::str::from_utf8(line).unwrap_or("");
            line.trim_end_matches(['\n', '\r'])
        })
        .collect()
}

/// Numbered source lines. Numbers are drawn by the stylesheet, so copying the
/// text does not copy them.
fn code(lines: &[&str], first: usize, limit: usize, cited: &[(usize, usize)]) -> String {
    let mut out = String::from("<pre class=\"source\" tabindex=\"0\">");
    for (offset, line) in lines.iter().take(limit).enumerate() {
        let number = first + offset;
        let mark = if cited
            .iter()
            .any(|(start, end)| (*start..=*end).contains(&number))
        {
            " class=\"cited\""
        } else {
            ""
        };
        let _ = write!(
            out,
            "<span data-n=\"{number}\"{mark}>{}\n</span>",
            esc(line)
        );
    }
    out.push_str("</pre>\n");
    out
}

pub(super) fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Claim text as HTML: paragraphs, headings, lists, code and bold. Anything
/// else, links and raw HTML included, stays visible as the text it is.
/// Headings move one level down, below the claim title.
pub(super) fn markdown(body: &str, title: &str) -> String {
    let mut out = String::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut list: Option<&str> = None;
    let mut lines = body.lines().peekable();
    while let Some(line) = lines.next() {
        let text = line.trim();
        let marker = list_marker(text);
        let heading = text
            .split_once(' ')
            .filter(|(marks, _)| !marks.is_empty() && marks.len() <= 6)
            .filter(|(marks, _)| marks.bytes().all(|byte| byte == b'#'));
        let continues = list.is_some() && !text.is_empty() && line.starts_with([' ', '\t']);
        if marker.is_none() && !continues {
            close_list(&mut out, &mut list);
        }
        if let Some(fence) = text
            .get(..3)
            .filter(|marks| *marks == "```" || *marks == "~~~")
        {
            close_paragraph(&mut out, &mut paragraph);
            close_list(&mut out, &mut list);
            out.push_str("<pre class=\"code\" tabindex=\"0\">");
            for line in lines.by_ref() {
                if line.trim_start().starts_with(fence) {
                    break;
                }
                let _ = writeln!(out, "{}", esc(line));
            }
            out.push_str("</pre>\n");
        } else if let Some((marks, text)) = heading {
            close_paragraph(&mut out, &mut paragraph);
            if marks.len() == 1 && text.trim() == title {
                continue;
            }
            let level = (marks.len() + 1).clamp(2, 4);
            let _ = writeln!(out, "<h{level}>{}</h{level}>", inline(text.trim()));
        } else if let Some((kind, text)) = marker {
            close_paragraph(&mut out, &mut paragraph);
            if list != Some(kind) {
                close_list(&mut out, &mut list);
                let _ = writeln!(out, "<{kind}>");
                list = Some(kind);
            }
            let mut item = text.to_string();
            while let Some(next) = lines.peek() {
                let next_text = next.trim();
                if next_text.is_empty()
                    || !next.starts_with([' ', '\t'])
                    || list_marker(next_text).is_some()
                {
                    break;
                }
                item.push(' ');
                item.push_str(next_text);
                lines.next();
            }
            let _ = writeln!(out, "<li>{}</li>", inline(&item));
        } else if text.is_empty() {
            close_paragraph(&mut out, &mut paragraph);
        } else {
            paragraph.push(text);
        }
    }
    close_paragraph(&mut out, &mut paragraph);
    close_list(&mut out, &mut list);
    out
}

fn close_paragraph(out: &mut String, lines: &mut Vec<&str>) {
    if !lines.is_empty() {
        let _ = writeln!(out, "<p>{}</p>", inline(&lines.join(" ")));
        lines.clear();
    }
}

fn close_list(out: &mut String, list: &mut Option<&str>) {
    if let Some(kind) = list.take() {
        let _ = writeln!(out, "</{kind}>");
    }
}

fn list_marker(text: &str) -> Option<(&'static str, &str)> {
    let (mark, rest) = text.split_once(' ')?;
    if matches!(mark, "-" | "*" | "+") {
        return Some(("ul", rest));
    }
    let digits = mark.strip_suffix(['.', ')'])?;
    (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())).then_some(("ol", rest))
}

/// `code` and **bold**; an unclosed mark is ordinary text.
fn inline(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    loop {
        let next = ["`", "**"]
            .into_iter()
            .filter_map(|mark| rest.find(mark).map(|at| (at, mark)))
            .min();
        let Some((at, mark)) = next else {
            out.push_str(&esc(rest));
            return out;
        };
        out.push_str(&esc(&rest[..at]));
        let after = &rest[at + mark.len()..];
        match after.find(mark).filter(|end| *end > 0) {
            Some(end) => {
                let tag = if mark == "`" { "code" } else { "strong" };
                let _ = write!(out, "<{tag}>{}</{tag}>", esc(&after[..end]));
                rest = &after[end + mark.len()..];
            }
            None => {
                out.push_str(mark);
                rest = after;
            }
        }
    }
}

/// One 24-unit line icon. They are decoration beside a text label, or sit in
/// a control that has its own name.
pub(super) fn icon(name: &str) -> String {
    let shape = match name {
        "menu" => "<path d=\"M4 8h16M4 16h16\"/>",
        "search" => "<circle cx=\"11\" cy=\"11\" r=\"6.5\"/><path d=\"m16 16 4 4\"/>",
        "lock" => "<rect x=\"5\" y=\"11\" width=\"14\" height=\"9\" rx=\"2.5\"/><path d=\"M8 11V8a4 4 0 0 1 8 0v3\"/>",
        "workspace" => "<path d=\"M4 8.5 12 4l8 4.5-8 4.5zM4 13l8 4.5 8-4.5\"/>",
        "claim" => "<path d=\"M6 4h8l4 4v12H6zM14 4v4h4M9 12.5h6M9 16h4\"/>",
        "draft" => "<path d=\"m5 19 1-4L15.5 5.5a2.1 2.1 0 0 1 3 3L9 18z\"/>",
        "graph" => "<circle cx=\"6\" cy=\"7\" r=\"2.5\"/><circle cx=\"18\" cy=\"9\" r=\"2.5\"/><circle cx=\"10\" cy=\"18\" r=\"2.5\"/><path d=\"m8.4 7.5 7.1 1.1M7 9.3l2.2 6.3M16.3 10.9l-4.7 5.3\"/>",
        "chevron" => "<path d=\"m7 10 5 5 5-5\"/>",
        "back" => "<path d=\"m14 6-6 6 6 6\"/>",
        "next" => "<path d=\"m10 6 6 6-6 6\"/>",
        "check" => "<circle cx=\"12\" cy=\"12\" r=\"8\"/><path d=\"m8.5 12.2 2.4 2.4 4.6-5\"/>",
        "warning" => "<path d=\"M12 4.5 20.5 19h-17zM12 10v4M12 16.6v.1\"/>",
        "conflict" => "<path d=\"M4 8h13l-3-3M20 16H7l3 3\"/>",
        "close" => "<path d=\"m7 7 10 10M17 7 7 17\"/>",
        "info" => "<path d=\"M12 11v5M12 7.6v.1\"/>",
        "list" => "<path d=\"M9 7h10M9 12h10M9 17h10M5 7v.1M5 12v.1M5 17v.1\"/>",
        "pause" => "<path d=\"M9 7v10M15 7v10\"/>",
        _ => "",
    };
    format!("<svg class=\"i\" viewBox=\"0 0 24 24\" aria-hidden=\"true\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.6\" stroke-linecap=\"round\" stroke-linejoin=\"round\">{shape}</svg>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_escapes_everything_it_does_not_render() {
        let html = markdown(
            "# T\n\n## Why <b>\n\nOne `a<b` and **two**\nlines [x](javascript:alert(1)) **open\n\n- a\n  more\n- b\n\n1. c\n\n```html\n<script>\n```\n",
            "T",
        );
        assert_eq!(
            html,
            "<h3>Why &lt;b&gt;</h3>\n<p>One <code>a&lt;b</code> and <strong>two</strong> lines [x](javascript:alert(1)) **open</p>\n<ul>\n<li>a more</li>\n<li>b</li>\n</ul>\n<ol>\n<li>c</li>\n</ol>\n<pre class=\"code\" tabindex=\"0\">&lt;script&gt;\n</pre>\n"
        );
    }

    #[test]
    fn markdown_survives_odd_input() {
        for body in [
            "", "`", "**", "``", "****", "é́", "```", "-", "- ", "1.", "#", "日本",
        ] {
            markdown(body, "");
        }
    }
}
