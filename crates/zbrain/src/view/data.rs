//! What the viewer is allowed to show. Every route reads claims through
//! [`Library::load`] and evidence through [`read_source`], so a page, the
//! JSON API, search and the graph can never disagree about what is trusted.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use crate::claims::{Claim, ClaimSource, ClaimStore, CLAIM_STATUS_APPROVED, CLAIM_STATUS_DRAFT};
use crate::clock::Clock;
use crate::coordination::coordination_lock_path;
use crate::evidence::{EvidenceValidator, VerifiedEvidence};
use crate::index::{fts5_query, IndexStore, SearchOptions};
use crate::paths::Paths;
use crate::workspace::{resolve_current_workspace, WorkspaceError, WIKI_TIERS};

/// The viewer's scope, fixed when it starts: later changes to
/// `default_workspace` do not widen or move it.
#[derive(Clone)]
pub(super) struct Viewer {
    pub paths: Paths,
    pub clock: Arc<dyn Clock>,
    pub scope: Scope,
}

#[derive(Clone)]
pub(super) enum Scope {
    /// Allowed workspaces; the first one answers `/` and `/api/*`.
    Workspaces(Vec<String>),
    /// No default workspace is configured yet.
    Unset,
    /// The configuration or the default workspace could not be read.
    Unreadable,
}

impl Viewer {
    pub fn with_default(paths: Paths, clock: Arc<dyn Clock>) -> Self {
        let scope = match resolve_current_workspace(&paths) {
            Ok(current) => Scope::Workspaces(vec![current.workspace]),
            Err(WorkspaceError::NoDefaultWorkspace) => Scope::Unset,
            Err(_) => Scope::Unreadable,
        };
        Self {
            paths,
            clock,
            scope,
        }
    }

    pub fn allowed(&self) -> &[String] {
        match &self.scope {
            Scope::Workspaces(names) => names,
            _ => &[],
        }
    }

    /// The allowed spelling of `name`, or `None`. A workspace outside the
    /// scope and one that does not exist are the same answer.
    pub fn find(&self, name: &str) -> Option<&str> {
        self.allowed()
            .iter()
            .find(|allowed| *allowed == name)
            .map(String::as_str)
    }
}

/// A workspace that could not be read. It carries no detail on purpose: the
/// underlying errors name files, and `zbrain doctor` reports them locally.
#[derive(Debug)]
pub(super) struct ReadFailure;

/// One workspace as the viewer may show it, read in full for each request.
pub(super) struct Library {
    pub workspace: String,
    /// Approved claims that pass every trust check and have not expired.
    pub claims: Vec<Claim>,
    /// Unreviewed drafts. Never mixed into `claims`.
    pub drafts: Vec<Claim>,
    pub expired: usize,
    /// Files in the wiki that failed a trust check, could not be parsed or are
    /// not claims. `reindex` counts the same files as invalid.
    pub rejected: usize,
}

impl Library {
    pub fn load(viewer: &Viewer, workspace: &str) -> Result<Self, ReadFailure> {
        let scan = ClaimStore::new(viewer.paths.clone())
            .scan_workspace_trusted(workspace)
            .map_err(|_| ReadFailure)?;
        let now = viewer.clock.now();
        let mut library = Self {
            workspace: workspace.to_string(),
            claims: Vec::new(),
            drafts: Vec::new(),
            expired: 0,
            rejected: scan.invalid.len() + scan.legacy_unindexed.len(),
        };
        for claim in scan.claims {
            match claim.status.as_str() {
                CLAIM_STATUS_APPROVED if crate::query::claim_stale_at(&claim, now) => {
                    library.expired += 1;
                }
                CLAIM_STATUS_APPROVED => library.claims.push(claim),
                CLAIM_STATUS_DRAFT => library.drafts.push(claim),
                _ => {}
            }
        }
        let order = |claim: &Claim| {
            let tier = WIKI_TIERS.iter().position(|tier| *tier == claim.tier);
            (
                tier.unwrap_or(WIKI_TIERS.len()),
                claim.title.to_lowercase(),
                claim.id.clone(),
            )
        };
        library.claims.sort_by_cached_key(order);
        library.drafts.sort_by_cached_key(order);
        Ok(library)
    }

    pub fn claim(&self, id: &str) -> Option<&Claim> {
        self.claims.iter().find(|claim| claim.id == id)
    }

    pub fn draft(&self, id: &str) -> Option<&Claim> {
        self.drafts.iter().find(|claim| claim.id == id)
    }

    /// Verified claims that cite `evidence`, with their citation.
    pub fn citations<'a>(&'a self, evidence: &str) -> Vec<(&'a Claim, &'a ClaimSource)> {
        self.claims
            .iter()
            .filter_map(|claim| {
                let source = claim.sources.iter().find(|source| source.id == evidence)?;
                Some((claim, source))
            })
            .collect()
    }

    /// Verified claims in a declared conflict with this one, from either
    /// side: the pairs `ask` blocks on. `contradicts` is left out because it
    /// is a heuristic hint, and a claim outside the verified set blocks nothing.
    pub fn conflicts<'a>(&'a self, claim: &Claim) -> Vec<&'a Claim> {
        self.claims
            .iter()
            .filter(|other| {
                other.id != claim.id
                    && (claim.conflicts_with.contains(&other.id)
                        || other.conflicts_with.contains(&claim.id))
            })
            .collect()
    }

    pub fn supported_by_this<'a>(&'a self, claim: &Claim) -> Vec<&'a Claim> {
        self.claims
            .iter()
            .filter(|other| other.supporting_claim_ids.contains(&claim.id))
            .collect()
    }
}

/// One subject row in the advisory ontology directory.
pub(super) struct SubjectEntry {
    pub slug: String,
    pub kind: String,
    pub aliases: Vec<String>,
    pub part_of: Vec<String>,
    pub depends_on: Vec<String>,
    pub approved_claim_count: usize,
}

/// Workspace-local subject directory. Counts use the same verified unexpired
/// claims the reader can already see; registry metadata stays advisory.
pub(super) struct SubjectDirectory {
    pub registry_present: bool,
    pub index_fresh: bool,
    pub problems: Vec<String>,
    pub subjects: Vec<SubjectEntry>,
    pub approved_claims_without_subject_count: usize,
}

pub(super) fn subject_directory(
    viewer: &Viewer,
    library: &Library,
) -> Result<SubjectDirectory, ReadFailure> {
    let registry = crate::ontology::Registry::load(&viewer.paths, &library.workspace)
        .map_err(|_| ReadFailure)?;
    let registry_path = crate::boundary::resolve_workspace_path(
        &viewer.paths,
        &library.workspace,
        crate::ontology::SUBJECTS_PATH,
    )
    .map_err(|_| ReadFailure)?;
    let mut counts: BTreeMap<String, usize> = registry
        .subjects
        .keys()
        .map(|slug| (slug.clone(), 0))
        .collect();
    let mut unfiled = 0;
    for claim in &library.claims {
        let mut resolved: BTreeSet<String> = BTreeSet::new();
        for value in &claim.about {
            if let Some(subject) = registry.resolve(value) {
                resolved.insert(subject.slug.clone());
            }
        }
        if resolved.is_empty() {
            unfiled += 1;
        }
        for slug in resolved {
            if let Some(count) = counts.get_mut(&slug) {
                *count += 1;
            }
        }
    }
    let subjects = registry
        .subjects
        .values()
        .map(|subject| SubjectEntry {
            slug: subject.slug.clone(),
            kind: subject.kind.clone(),
            aliases: subject.aliases.clone(),
            part_of: subject.part_of.clone(),
            depends_on: subject.depends_on.clone(),
            approved_claim_count: counts.get(&subject.slug).copied().unwrap_or(0),
        })
        .collect();
    let locked = coordination_lock_path(&viewer.paths, &library.workspace)
        .is_ok_and(|path| path.symlink_metadata().is_ok());
    let index_fresh = locked
        && IndexStore::new(viewer.paths.clone())
            .check_fresh(&library.workspace)
            .is_ok();
    Ok(SubjectDirectory {
        registry_present: registry_path.symlink_metadata().is_ok(),
        index_fresh,
        problems: registry.problems,
        subjects,
        approved_claims_without_subject_count: unfiled,
    })
}

/// One visible claim linked from an advisory subject. The title is metadata
/// for navigation to the claim page; no claim body is duplicated here.
pub(super) struct VisibleSubjectClaim {
    pub id: String,
    pub title: String,
}

pub(super) struct OntologySubjectNode {
    pub slug: String,
    pub kind: String,
    pub claims: Vec<VisibleSubjectClaim>,
}

pub(super) struct OntologyRelationship {
    pub source: String,
    pub target: String,
    pub kind: String,
}

pub(super) struct OntologyRelationshipGraph {
    pub registry_present: bool,
    pub problems: Vec<String>,
    pub subjects: Vec<OntologySubjectNode>,
    pub relationships: Vec<OntologyRelationship>,
}

/// Reads the live advisory registry and links only claims already visible in
/// this reader. Revoked, expired, draft, tampered and otherwise rejected
/// claims are absent because they are absent from `library.claims`.
pub(super) fn relationship_graph(
    viewer: &Viewer,
    library: &Library,
) -> Result<OntologyRelationshipGraph, ReadFailure> {
    let registry_path = crate::boundary::resolve_workspace_path(
        &viewer.paths,
        &library.workspace,
        crate::ontology::SUBJECTS_PATH,
    )
    .map_err(|_| ReadFailure)?;
    let registry = crate::ontology::Registry::load(&viewer.paths, &library.workspace)
        .map_err(|_| ReadFailure)?;
    let mut relationships = Vec::new();
    let mut subjects = Vec::new();
    for subject in registry.subjects.values() {
        for target in &subject.part_of {
            relationships.push(OntologyRelationship {
                source: subject.slug.clone(),
                target: target.clone(),
                kind: "part_of".into(),
            });
        }
        for target in &subject.depends_on {
            relationships.push(OntologyRelationship {
                source: subject.slug.clone(),
                target: target.clone(),
                kind: "depends_on".into(),
            });
        }
        let mut claims = BTreeMap::new();
        for claim in &library.claims {
            if claim
                .about
                .iter()
                .filter_map(|value| registry.resolve(value))
                .any(|resolved| resolved.slug == subject.slug)
            {
                claims.insert(
                    claim.id.clone(),
                    VisibleSubjectClaim {
                        id: claim.id.clone(),
                        title: claim.title.clone(),
                    },
                );
            }
        }
        subjects.push(OntologySubjectNode {
            slug: subject.slug.clone(),
            kind: subject.kind.clone(),
            claims: claims.into_values().collect(),
        });
    }
    Ok(OntologyRelationshipGraph {
        registry_present: registry_path.symlink_metadata().is_ok(),
        problems: registry.problems,
        subjects,
        relationships,
    })
}

/// Redacted proposal review data. In particular this struct has no revision
/// byte payloads, claim bodies, evidence snapshots, or mutation inputs.
pub(super) struct RedactedProposal {
    pub id: String,
    pub status: String,
    pub stale: bool,
    pub digest: String,
    pub base_digest: String,
    pub created_at: String,
    pub updated_at: String,
    pub source_agent: String,
    pub source_campaign_id: String,
    pub source_batch_id: String,
    pub source_claim_count: usize,
    pub changes: Vec<crate::ontology_proposal::ProposalChange>,
    pub noops: Vec<crate::ontology_proposal::ProposalChange>,
    pub issues: Vec<crate::ontology_proposal::ValidationIssue>,
    pub current_preview_available: bool,
    pub current_issues: Vec<crate::ontology_proposal::ValidationIssue>,
    pub transitions: Vec<crate::ontology_proposal::ProposalTransition>,
    pub revision_targets: Vec<(String, String, String)>,
}

pub(super) struct OntologyProposalReview {
    pub proposals: Vec<RedactedProposal>,
    pub base_digest_available: bool,
}

/// Lists workspace-local proposal metadata without taking the coordination
/// lock. The viewer never writes staging metadata, and application remains a
/// CLI-only owner action.
pub(super) fn proposal_review(
    viewer: &Viewer,
    workspace: &str,
) -> Result<OntologyProposalReview, ReadFailure> {
    let store = crate::ontology_proposal::ProposalStore::new(viewer.paths.clone());
    let proposals = store
        .list_proposals_unlocked(workspace)
        .map_err(|_| ReadFailure)?;
    let current_base =
        crate::ontology_proposal::proposal_base_digest(&viewer.paths, workspace).ok();
    let redacted = proposals
        .into_iter()
        .map(|proposal| {
            let stale = matches!(
                proposal.status.as_str(),
                crate::ontology_proposal::PROPOSAL_STATUS_PENDING
                    | crate::ontology_proposal::PROPOSAL_STATUS_APPROVED
            ) && current_base
                .as_ref()
                .is_some_and(|current| *current != proposal.base_digest);
            let current_preview = if matches!(
                proposal.status.as_str(),
                crate::ontology_proposal::PROPOSAL_STATUS_PENDING
                    | crate::ontology_proposal::PROPOSAL_STATUS_APPROVED
            ) {
                crate::ontology_proposal::preview_proposal_operations_for_review(
                    &viewer.paths,
                    workspace,
                    &proposal.source,
                    &proposal.operations,
                )
                .ok()
            } else {
                None
            };
            let current_preview_available = current_preview.is_some();
            let current_issues = current_preview
                .map(|preview| preview.issues)
                .unwrap_or_default();
            RedactedProposal {
                id: proposal.id,
                status: proposal.status,
                stale,
                digest: proposal.digest,
                base_digest: proposal.base_digest,
                created_at: proposal.created_at,
                updated_at: proposal.updated_at,
                source_agent: proposal.source.agent,
                source_campaign_id: proposal.source.campaign_id,
                source_batch_id: proposal.source.batch_id,
                source_claim_count: proposal.source.claim_ids.len(),
                changes: proposal.preview.changes,
                noops: proposal.preview.noops,
                issues: proposal.preview.issues,
                current_preview_available,
                current_issues,
                transitions: proposal.transitions,
                revision_targets: proposal
                    .revision
                    .map(|revision| {
                        revision
                            .targets
                            .into_iter()
                            .map(|target| (target.path, target.before_sha256, target.after_sha256))
                            .collect()
                    })
                    .unwrap_or_default(),
            }
        })
        .collect();
    Ok(OntologyProposalReview {
        proposals: redacted,
        base_digest_available: current_base.is_some(),
    })
}

/// Reads a cited snapshot and checks the returned bytes against the digest
/// the owner signed in `source`.
pub(super) fn read_source(
    viewer: &Viewer,
    workspace: &str,
    source: &ClaimSource,
) -> Result<VerifiedEvidence, ReadFailure> {
    let verified = EvidenceValidator::new(viewer.paths.clone(), workspace)
        .map_err(|_| ReadFailure)?
        .read_verified(&source.id)
        .map_err(|_| ReadFailure)?;
    if verified.snapshot_digest != source.digest {
        return Err(ReadFailure);
    }
    Ok(verified)
}

pub(super) enum Search {
    /// No query was given.
    Idle,
    /// Verified claim ids in rank order.
    Hits(Vec<String>),
    /// The query has no term the index can look up.
    NoTerms,
    /// The index is missing, dirty, stale or rejected; browsing still works.
    Unavailable,
}

/// Searches the index and keeps only hits in the verified set. It reads the
/// index directly rather than through `ask`, so a miss is never recorded.
pub(super) fn search(viewer: &Viewer, library: &Library, query: &str) -> Search {
    // Taking the workspace lock creates its file. `reindex` always leaves one
    // behind, so without it there is no usable index and nothing to create.
    let locked = coordination_lock_path(&viewer.paths, &library.workspace)
        .is_ok_and(|path| path.symlink_metadata().is_ok());
    if !locked {
        return Search::Unavailable;
    }
    let index = IndexStore::new(viewer.paths.clone());
    if index.check_fresh(&library.workspace).is_err() {
        return Search::Unavailable;
    }
    if query.trim().is_empty() {
        return Search::Idle;
    }
    if fts5_query(query).is_empty() {
        return Search::NoTerms;
    }
    let options = SearchOptions {
        query: query.to_string(),
        statuses: vec![CLAIM_STATUS_APPROVED.to_string()],
        limit: (library.claims.len() + library.expired).max(1) as i64,
    };
    match index.search(&library.workspace, options) {
        Ok(hits) => Search::Hits(
            hits.into_iter()
                .filter(|hit| library.claim(&hit.id).is_some())
                .map(|hit| hit.id)
                .collect(),
        ),
        Err(_) => Search::Unavailable,
    }
}

/// A node or edge exists only if the verified claims say so: supporting
/// claims, cited snapshots and declared conflicts. `about` is left out
/// because it is not covered by the approval signature.
pub(super) struct Graph<'a> {
    pub nodes: Vec<Node<'a>>,
    pub edges: Vec<Edge>,
    /// Claims left out because the workspace is larger than the node limit.
    pub omitted: usize,
}

pub(super) enum Node<'a> {
    Claim(&'a Claim),
    Evidence(&'a ClaimSource),
}

impl Node<'_> {
    pub fn id(&self) -> &str {
        match self {
            Self::Claim(claim) => &claim.id,
            Self::Evidence(source) => &source.id,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Claim(claim) => &claim.title,
            Self::Evidence(source) => source_name(&source.title),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Relation {
    Supports,
    Cites,
    Conflicts,
}

/// `from` and `to` are node positions. `Supports` runs from the supporting
/// claim, `Cites` from the claim; `Conflicts` has no direction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Edge {
    pub from: usize,
    pub to: usize,
    pub relation: Relation,
}

/// The layout compares every pair of nodes, so the page stays responsive only
/// up to a few hundred of them.
pub(super) const GRAPH_CLAIM_LIMIT: usize = 300;

pub(super) fn graph(library: &Library) -> Graph<'_> {
    let claims = &library.claims[..library.claims.len().min(GRAPH_CLAIM_LIMIT)];
    let mut nodes: Vec<Node> = claims.iter().map(Node::Claim).collect();
    let mut sources: Vec<&ClaimSource> = claims.iter().flat_map(|claim| &claim.sources).collect();
    sources.sort_by(|a, b| (source_name(&a.title), &a.id).cmp(&(source_name(&b.title), &b.id)));
    sources.dedup_by(|a, b| a.id == b.id);
    nodes.extend(sources.into_iter().map(Node::Evidence));
    let position: HashMap<String, usize> = nodes
        .iter()
        .enumerate()
        .map(|(at, node)| (node.id().to_string(), at))
        .collect();
    let mut edges: Vec<Edge> = Vec::new();
    let mut add = |from: usize, other: &str, relation: Relation| {
        let Some(&to) = position.get(other) else {
            return;
        };
        let edge = match relation {
            Relation::Supports => Edge {
                from: to,
                to: from,
                relation,
            },
            Relation::Cites => Edge { from, to, relation },
            Relation::Conflicts => Edge {
                from: from.min(to),
                to: from.max(to),
                relation,
            },
        };
        if edge.from != edge.to && !edges.contains(&edge) {
            edges.push(edge);
        }
    };
    for (at, claim) in claims.iter().enumerate() {
        for id in &claim.supporting_claim_ids {
            add(at, id, Relation::Supports);
        }
        for source in &claim.sources {
            add(at, &source.id, Relation::Cites);
        }
        for id in &claim.conflicts_with {
            add(at, id, Relation::Conflicts);
        }
    }
    Graph {
        nodes,
        edges,
        omitted: library.claims.len() - claims.len(),
    }
}

/// The last path segment of an origin, or the whole origin when it has none.
pub(super) fn source_name(origin: &str) -> &str {
    origin
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_name_is_the_last_segment() {
        for (origin, want) in [
            ("https://docs.example.test/a/deploy.md", "deploy.md"),
            ("file://notes/", "notes"),
            ("plain", "plain"),
            ("///", "///"),
            ("", ""),
        ] {
            assert_eq!(source_name(origin), want, "{origin}");
        }
    }
}
