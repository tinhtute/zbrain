//! Owner-local ontology approval, recoverable application, and rollback.
//! MCP never exposes these operations; they require local owner intent.

use std::collections::BTreeMap;
use std::path::PathBuf;

use base64::Engine as _;

use crate::boundary::{safe_relative_path, validate_workspace};
use crate::claims::{
    message, render_claim_markdown, Claim, ClaimError, ClaimStore, CLAIM_STATUS_APPROVED,
};
use crate::clock::rfc3339;
use crate::coordination::{acquire_workspace_lock, begin_canonical_mutation_unlocked};
use crate::index::IndexStore;
use crate::ontology::{render_registry, Registry, Subject};
use crate::ontology_proposal::{
    encode_proposal_json, preview_proposal_operations_for_apply, proposal_base_digest,
    OntologyRevision, OntologyRevisionTarget, Proposal, ProposalStore, ProposalTransition,
    PROPOSAL_STATUS_APPLIED, PROPOSAL_STATUS_APPROVED, PROPOSAL_STATUS_ROLLED_BACK,
};
use crate::paths::Paths;
use crate::transition::{
    check_pending_transition_unlocked, new_pending_transition_id,
    recover_pending_transition_for_mutation_unlocked, recover_pending_transition_unlocked,
    transition_sha256, write_pending_transition_unlocked, PendingTransition,
    PendingTransitionTarget, TRANSITION_PREIMAGE_MISSING,
};

const BASE64: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::STANDARD;
const ONTOLOGY_APPLY_KIND: &str = "ontology-apply";
const ONTOLOGY_ROLLBACK_KIND: &str = "ontology-rollback";

fn io_message(prefix: impl std::fmt::Display, err: std::io::Error) -> ClaimError {
    message(format!("{prefix}: {err}"))
}

fn transition_error(err: crate::transition::TransitionError) -> ClaimError {
    message(err.to_string())
}

#[derive(Clone)]
pub struct OntologyApplyStore {
    pub paths: Paths,
}

impl OntologyApplyStore {
    pub fn new(paths: Paths) -> Self {
        Self { paths }
    }

    /// Approve a proposal only when the owner confirmation binds the exact
    /// current proposal digest. Any edit or replayed digest fails closed.
    pub fn approve_proposal(
        &self,
        workspace: &str,
        proposal_id: &str,
        confirmation_digest: &str,
        by: &str,
    ) -> Result<Proposal, ClaimError> {
        let _lock = acquire_workspace_lock(&self.paths, workspace, true)
            .map_err(|err| message(format!("acquire ontology review lock: {err}")))?;
        check_pending_transition_unlocked(&self.paths, workspace).map_err(|err| {
            message(format!(
                "cannot review ontology proposal during pending transition: {err}"
            ))
        })?;
        let proposals = ProposalStore::new(self.paths.clone());
        let proposal = proposals.read_proposal_unlocked(workspace, proposal_id)?;
        if confirmation_digest != proposal.digest() {
            return Err(message(format!(
                "owner confirmation digest does not match proposal {proposal_id}; review the current digest again"
            )));
        }
        proposals.transition_proposal_unlocked(workspace, proposal_id, PROPOSAL_STATUS_APPROVED, by)
    }

    pub fn reject_proposal(
        &self,
        workspace: &str,
        proposal_id: &str,
        by: &str,
    ) -> Result<Proposal, ClaimError> {
        let _lock = acquire_workspace_lock(&self.paths, workspace, true)
            .map_err(|err| message(format!("acquire ontology rejection lock: {err}")))?;
        check_pending_transition_unlocked(&self.paths, workspace).map_err(|err| {
            message(format!(
                "cannot reject ontology proposal during pending transition: {err}"
            ))
        })?;
        ProposalStore::new(self.paths.clone()).transition_proposal_unlocked(
            workspace,
            proposal_id,
            crate::ontology_proposal::PROPOSAL_STATUS_REJECTED,
            by,
        )
    }

    pub fn apply_proposal(
        &self,
        workspace: &str,
        proposal_id: &str,
    ) -> Result<Proposal, ClaimError> {
        let applied = {
            let _lock = acquire_workspace_lock(&self.paths, workspace, true)
                .map_err(|err| message(format!("acquire ontology application lock: {err}")))?;
            recover_pending_transition_for_mutation_unlocked(&self.paths, workspace)
                .map_err(transition_error)?;
            let proposals = ProposalStore::new(self.paths.clone());
            let proposal = proposals.read_proposal_unlocked(workspace, proposal_id)?;
            if proposal.status != PROPOSAL_STATUS_APPROVED {
                return Err(message(format!(
                    "ontology proposal {proposal_id} must be locally approved before application"
                )));
            }
            let current_base = proposal_base_digest(&self.paths, workspace)?;
            if current_base != proposal.base_digest {
                return Err(message(format!(
                    "ontology proposal {proposal_id} is stale: workspace or trusted source inputs changed since staging"
                )));
            }
            let preview = preview_proposal_operations_for_apply(
                &self.paths,
                workspace,
                &proposal.source,
                &proposal.operations,
            )?;
            if preview.digest != proposal.preview.digest || !preview.valid {
                return Err(message(format!(
                    "ontology proposal {proposal_id} preview no longer validates against its staged base"
                )));
            }

            let at = rfc3339(chrono::Utc::now());
            let mut updated = proposal.clone();
            let plan = build_application_plan(&self.paths, workspace, &proposal, &at)?;
            updated.transitions.push(ProposalTransition {
                from: proposal.status.clone(),
                to: PROPOSAL_STATUS_APPLIED.into(),
                at: at.clone(),
                by: "owner".into(),
            });
            updated.status = PROPOSAL_STATUS_APPLIED.into();
            updated.updated_at = at;
            updated.revision = Some(plan.revision.clone());
            let proposal_bytes = encode_proposal_json(&updated)?;
            let root = validate_workspace(&self.paths, workspace).map_err(ClaimError::Boundary)?;
            let proposal_relative = format!("ontology/proposals/{proposal_id}.json");
            let proposal_before = read_required(root.join(&proposal_relative), &proposal_relative)?;
            let mut targets = plan.targets;
            targets.push(target_for_bytes(
                &proposal_relative,
                &proposal_before,
                &proposal_bytes,
            ));
            targets.sort_by(|left, right| left.path.cmp(&right.path));

            begin_canonical_mutation_unlocked(&self.paths, workspace)
                .map_err(|err| message(format!("begin ontology application mutation: {err}")))?;
            write_pending_transition_unlocked(
                &self.paths,
                workspace,
                PendingTransition {
                    operation_id: new_pending_transition_id().map_err(ClaimError::Io)?,
                    kind: ONTOLOGY_APPLY_KIND.into(),
                    workspace: workspace.into(),
                    targets,
                },
            )
            .map_err(transition_error)?;
            recover_pending_transition_unlocked(&self.paths, workspace)
                .map_err(transition_error)?;
            updated
        };

        IndexStore::new(self.paths.clone()).rebuild(workspace).map_err(|err| {
            message(format!(
                "ontology proposal {proposal_id} applied canonically, but index rebuild failed: {err}"
            ))
        })?;
        Ok(applied)
    }

    pub fn rollback_proposal(
        &self,
        workspace: &str,
        proposal_id: &str,
    ) -> Result<Proposal, ClaimError> {
        let rolled_back = {
            let _lock = acquire_workspace_lock(&self.paths, workspace, true)
                .map_err(|err| message(format!("acquire ontology rollback lock: {err}")))?;
            recover_pending_transition_for_mutation_unlocked(&self.paths, workspace)
                .map_err(transition_error)?;
            let proposals = ProposalStore::new(self.paths.clone());
            let proposal = proposals.read_proposal_unlocked(workspace, proposal_id)?;
            if proposal.status != PROPOSAL_STATUS_APPLIED {
                return Err(message(format!(
                    "only applied ontology proposal {proposal_id} can be rolled back"
                )));
            }
            let revision = proposal.revision.clone().ok_or_else(|| {
                message(format!(
                    "ontology proposal {proposal_id} has no recoverable revision record"
                ))
            })?;
            let root = validate_workspace(&self.paths, workspace).map_err(ClaimError::Boundary)?;
            let claim_store = ClaimStore::new(self.paths.clone());
            Registry::load(&self.paths, workspace).map_err(|err| {
                message(format!(
                    "workspace {workspace:?} ontology registry is not rebuildable; refusing ontology rollback: {err}"
                ))
            })?;
            let indexability_scan = claim_store.scan_workspace_trusted(workspace)?;
            if !indexability_scan.invalid.is_empty()
                || !indexability_scan.legacy_unindexed.is_empty()
            {
                return Err(message(format!(
                    "workspace {workspace:?} is not cleanly indexable; refusing ontology rollback"
                )));
            }
            let mut expected_claim_paths = BTreeMap::new();
            for change in proposal
                .preview
                .changes
                .iter()
                .filter(|change| change.operation == "link_claim")
            {
                if expected_claim_paths.contains_key(&change.claim_id) {
                    continue;
                }
                let scan = claim_store.scan_workspace(workspace)?;
                let claim = scan
                    .claims
                    .iter()
                    .find(|claim| claim.id == change.claim_id)
                    .ok_or_else(|| {
                        message(format!(
                            "ontology proposal {} rollback validation could not resolve canonical claim {}",
                            proposal.id, change.claim_id
                        ))
                    })?;
                let path = claim_store.claim_file_path(workspace, claim)?;
                let relative = path
                    .strip_prefix(&root)
                    .map_err(|_| {
                        message(format!(
                            "claim {} resolves outside workspace during rollback validation",
                            change.claim_id
                        ))
                    })?
                    .to_string_lossy()
                    .replace('\\', "/");
                expected_claim_paths.insert(change.claim_id.clone(), relative);
            }
            validate_revision_completeness(&proposal, &revision, &expected_claim_paths)?;
            let mut targets = Vec::new();
            for target in &revision.targets {
                let path = root.join(&target.path);
                let bytes = std::fs::read(&path).map_err(|err| {
                    if err.kind() == std::io::ErrorKind::NotFound {
                        message(format!(
                            "rollback of ontology proposal {proposal_id} is blocked: {} is missing",
                            target.path
                        ))
                    } else {
                        io_message(format!("read rollback target {}", target.path), err)
                    }
                })?;
                if transition_sha256(&bytes) != target.after_sha256 {
                    return Err(message(format!(
                        "rollback of ontology proposal {proposal_id} is blocked: {} changed after application",
                        target.path
                    )));
                }
                let before_bytes = BASE64.decode(&target.before_bytes_base64).map_err(|err| {
                    message(format!("decode revision bytes for {}: {err}", target.path))
                })?;
                let before_missing = target.before_sha256 == TRANSITION_PREIMAGE_MISSING;
                if !before_missing && transition_sha256(&before_bytes) != target.before_sha256 {
                    return Err(message(format!(
                        "stored rollback bytes for {} do not match their recorded digest",
                        target.path
                    )));
                }
                if target.path == crate::ontology::SUBJECTS_PATH {
                    validate_rollback_subject_references(
                        workspace,
                        &root,
                        &claim_store,
                        &bytes,
                        if before_missing { &[] } else { &before_bytes },
                        &revision,
                        proposal_id,
                    )?;
                }
                targets.push(PendingTransitionTarget {
                    path: target.path.clone(),
                    preimage_sha256: target.after_sha256.clone(),
                    target_sha256: target.before_sha256.clone(),
                    target_bytes: if before_missing {
                        Vec::new()
                    } else {
                        before_bytes
                    },
                });
            }

            let at = rfc3339(chrono::Utc::now());
            let mut updated = proposal.clone();
            updated.transitions.push(ProposalTransition {
                from: proposal.status.clone(),
                to: PROPOSAL_STATUS_ROLLED_BACK.into(),
                at: at.clone(),
                by: "owner".into(),
            });
            updated.status = PROPOSAL_STATUS_ROLLED_BACK.into();
            updated.updated_at = at;
            let proposal_bytes = encode_proposal_json(&updated)?;
            let proposal_relative = format!("ontology/proposals/{proposal_id}.json");
            let proposal_before = read_required(root.join(&proposal_relative), &proposal_relative)?;
            targets.push(target_for_bytes(
                &proposal_relative,
                &proposal_before,
                &proposal_bytes,
            ));
            targets.sort_by(|left, right| left.path.cmp(&right.path));

            begin_canonical_mutation_unlocked(&self.paths, workspace)
                .map_err(|err| message(format!("begin ontology rollback mutation: {err}")))?;
            write_pending_transition_unlocked(
                &self.paths,
                workspace,
                PendingTransition {
                    operation_id: new_pending_transition_id().map_err(ClaimError::Io)?,
                    kind: ONTOLOGY_ROLLBACK_KIND.into(),
                    workspace: workspace.into(),
                    targets,
                },
            )
            .map_err(transition_error)?;
            recover_pending_transition_unlocked(&self.paths, workspace)
                .map_err(transition_error)?;
            updated
        };

        IndexStore::new(self.paths.clone()).rebuild(workspace).map_err(|err| {
            message(format!(
                "ontology proposal {proposal_id} rolled back canonically, but index rebuild failed: {err}"
            ))
        })?;
        Ok(rolled_back)
    }
}

fn validate_rollback_subject_references(
    workspace: &str,
    root: &std::path::Path,
    claim_store: &ClaimStore,
    after_bytes: &[u8],
    before_bytes: &[u8],
    revision: &OntologyRevision,
    proposal_id: &str,
) -> Result<(), ClaimError> {
    let after_registry = crate::ontology::Registry::parse(after_bytes);
    let before_registry = crate::ontology::Registry::parse(before_bytes);
    let removed = after_registry
        .subjects
        .keys()
        .filter(|slug| !before_registry.subjects.contains_key(*slug))
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    if removed.is_empty() {
        return Ok(());
    }
    let rollback_paths = revision
        .targets
        .iter()
        .map(|target| target.path.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let scan = claim_store.scan_workspace(workspace)?;
    for claim in scan
        .claims
        .iter()
        .filter(|claim| claim.status == crate::claims::CLAIM_STATUS_APPROVED)
    {
        let references_removed = claim.about.iter().any(|value| {
            after_registry
                .resolve(value)
                .is_some_and(|subject| removed.contains(&subject.slug))
        });
        if !references_removed {
            continue;
        }
        let path = claim_store.claim_file_path(workspace, claim)?;
        let relative = path
            .strip_prefix(root)
            .map_err(|_| message(format!("claim {} resolves outside workspace", claim.id)))?
            .to_string_lossy()
            .replace('\\', "/");
        if rollback_paths.contains(relative.as_str()) {
            continue;
        }
        let current = read_required(path, &claim.path)?;
        let unchanged_since_application = revision
            .subject_reference_digests
            .get(&claim.id)
            .is_some_and(|digest| *digest == transition_sha256(&current));
        if !unchanged_since_application {
            return Err(message(format!(
                "rollback of ontology proposal {proposal_id} is blocked: claim {} references a removed subject and changed after application",
                claim.id
            )));
        }
    }
    Ok(())
}

fn validate_revision_completeness(
    proposal: &Proposal,
    revision: &OntologyRevision,
    expected_claim_paths: &BTreeMap<String, String>,
) -> Result<(), ClaimError> {
    let registry_required = proposal
        .preview
        .changes
        .iter()
        .any(|change| change.operation != "link_claim");
    if registry_required
        && !revision
            .targets
            .iter()
            .any(|target| target.path == crate::ontology::SUBJECTS_PATH)
    {
        return Err(message(format!(
            "ontology proposal {} revision is incomplete: missing registry target",
            proposal.id
        )));
    }
    let mut required_claims = std::collections::BTreeSet::new();
    for change in proposal
        .preview
        .changes
        .iter()
        .filter(|change| change.operation == "link_claim")
    {
        required_claims.insert(change.claim_id.clone());
    }
    for claim_id in &required_claims {
        let expected_path = expected_claim_paths.get(claim_id).ok_or_else(|| {
            message(format!(
                "ontology proposal {} revision validation could not resolve canonical claim target {claim_id}",
                proposal.id
            ))
        })?;
        if !revision
            .targets
            .iter()
            .any(|target| target.path == *expected_path)
        {
            return Err(message(format!(
                "ontology proposal {} revision is incomplete: missing exact claim target {expected_path}",
                proposal.id
            )));
        }
    }
    let expected_target_count = usize::from(registry_required) + required_claims.len();
    if revision.targets.len() != expected_target_count {
        return Err(message(format!(
            "ontology proposal {} revision is incomplete: expected {expected_target_count} canonical targets, found {}",
            proposal.id,
            revision.targets.len()
        )));
    }
    let mut seen_paths = std::collections::BTreeSet::new();
    for target in &revision.targets {
        if safe_relative_path(&target.path).is_err() || target.path.starts_with('/') {
            return Err(message(format!(
                "ontology proposal {} revision contains unsafe target path {:?}",
                proposal.id, target.path
            )));
        }
        if !seen_paths.insert(target.path.clone()) {
            return Err(message(format!(
                "ontology proposal {} revision contains duplicate target path {:?}",
                proposal.id, target.path
            )));
        }
        let missing_preimage = target.before_sha256 == TRANSITION_PREIMAGE_MISSING;
        if missing_preimage && !target.before_bytes_base64.is_empty() {
            return Err(message(format!(
                "ontology proposal {} revision target {} carries bytes for a missing preimage",
                proposal.id, target.path
            )));
        }
        let is_claim_target = expected_claim_paths
            .values()
            .any(|path| path == &target.path);
        if missing_preimage && is_claim_target {
            return Err(message(format!(
                "ontology proposal {} revision target {} is an existing signed claim and cannot have a missing preimage",
                proposal.id, target.path
            )));
        }
        let before_bytes = BASE64.decode(&target.before_bytes_base64).map_err(|err| {
            message(format!(
                "ontology proposal {} revision target {} has invalid preimage bytes: {err}",
                proposal.id, target.path
            ))
        })?;
        if !missing_preimage && transition_sha256(&before_bytes) != target.before_sha256 {
            return Err(message(format!(
                "ontology proposal {} revision target {} preimage bytes do not match their recorded digest",
                proposal.id, target.path
            )));
        }
    }
    Ok(())
}

struct ApplicationPlan {
    targets: Vec<PendingTransitionTarget>,
    revision: OntologyRevision,
}

fn build_application_plan(
    paths: &Paths,
    workspace: &str,
    proposal: &Proposal,
    at: &str,
) -> Result<ApplicationPlan, ClaimError> {
    let root = validate_workspace(paths, workspace).map_err(ClaimError::Boundary)?;
    let registry_relative = crate::ontology::SUBJECTS_PATH;
    let registry_path = root.join(registry_relative);
    let registry_before_exists = registry_path.exists();
    let registry_before = if registry_before_exists {
        std::fs::read(&registry_path).map_err(|err| io_message("read ontology registry", err))?
    } else {
        Vec::new()
    };
    let mut registry = Registry::load(paths, workspace)?;
    let original_registry = registry.clone();
    let registry_needed = proposal
        .preview
        .changes
        .iter()
        .any(|change| change.operation != "link_claim");

    let mut targets = Vec::new();
    let mut revision_targets = Vec::new();
    if registry_needed {
        let mut registry_changes = proposal
            .preview
            .changes
            .iter()
            .filter(|change| change.operation != "link_claim")
            .collect::<Vec<_>>();
        registry_changes.sort_by_key(|change| match change.operation.as_str() {
            "add_subject" => 0,
            "add_alias" => 1,
            "add_relation" => 2,
            _ => 3,
        });
        for change in registry_changes {
            apply_registry_change(&mut registry, change);
        }
        let registry_after = render_registry(&registry).into_bytes();
        if registry_after.len() as u64 > crate::ontology::MAX_REGISTRY_BYTES {
            return Err(message(format!(
                "ontology proposal {} renders a registry over the {} byte limit; refusing publication",
                proposal.id,
                crate::ontology::MAX_REGISTRY_BYTES
            )));
        }
        let roundtrip = Registry::parse(&registry_after);
        if !roundtrip.problems.is_empty() || roundtrip.subjects != registry.subjects {
            return Err(message(format!(
                "ontology proposal {} renders an invalid ontology registry: {}",
                proposal.id,
                roundtrip.problems.join("; ")
            )));
        }
        if registry != original_registry || !registry_before_exists {
            targets.push(if registry_before_exists {
                target_for_bytes(registry_relative, &registry_before, &registry_after)
            } else {
                target_for_created_bytes(registry_relative, &registry_after)
            });
            revision_targets.push(OntologyRevisionTarget {
                path: registry_relative.into(),
                before_sha256: if registry_before_exists {
                    transition_sha256(&registry_before)
                } else {
                    TRANSITION_PREIMAGE_MISSING.into()
                },
                before_bytes_base64: BASE64.encode(&registry_before),
                after_sha256: transition_sha256(&registry_after),
            });
        }
    }

    let store = ClaimStore::new(paths.clone());
    let scan = store.scan_workspace_trusted(workspace)?;
    if !scan.invalid.is_empty() || !scan.legacy_unindexed.is_empty() {
        return Err(message(format!(
            "workspace {workspace:?} is not cleanly indexable; refusing ontology application"
        )));
    }
    let linked_claim_ids = proposal
        .preview
        .changes
        .iter()
        .filter(|change| change.operation == "link_claim")
        .map(|change| change.claim_id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let mut subject_reference_digests = BTreeMap::new();
    if registry_needed {
        let before_registry = if registry_before_exists {
            Registry::parse(&registry_before)
        } else {
            Registry::default()
        };
        let added = registry
            .subjects
            .keys()
            .filter(|slug| !before_registry.subjects.contains_key(*slug))
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        if !added.is_empty() {
            for claim in scan
                .claims
                .iter()
                .filter(|claim| claim.status == CLAIM_STATUS_APPROVED)
            {
                if linked_claim_ids.contains(&claim.id) {
                    continue;
                }
                let references_added = claim.about.iter().any(|value| {
                    let normalized = crate::ontology::normalize(value);
                    registry.subjects.values().any(|subject| {
                        added.contains(&subject.slug)
                            && (subject.slug == normalized
                                || subject
                                    .aliases
                                    .iter()
                                    .any(|alias| crate::ontology::normalize(alias) == normalized))
                    })
                });
                if !references_added {
                    continue;
                }
                let path = store.claim_file_path(workspace, claim)?;
                let bytes = read_required(path, &claim.path)?;
                subject_reference_digests.insert(claim.id.clone(), transition_sha256(&bytes));
            }
        }
    }
    let mut claims = BTreeMap::<String, Claim>::new();
    for claim in scan.claims {
        if claim.status == CLAIM_STATUS_APPROVED {
            claims.insert(claim.id.clone(), claim);
        }
    }
    let mut edited_claims = BTreeMap::<String, (Claim, Vec<u8>, Vec<u8>)>::new();
    for change in proposal
        .preview
        .changes
        .iter()
        .filter(|change| change.operation == "link_claim")
    {
        let claim_id = &change.claim_id;
        let subject = &change.subject;
        let original = claims.get(claim_id).ok_or_else(|| {
            message(format!(
                "link operation claim {claim_id} is not approved and readable"
            ))
        })?;
        let mut edited = edited_claims
            .get(claim_id)
            .map(|(claim, _, _)| claim.clone())
            .unwrap_or_else(|| original.clone());
        if !edited.about.iter().any(|value| value == subject) {
            edited.about.push(subject.clone());
            edited.about.sort();
            edited.about.dedup();
        }
        let before = if let Some((_, before, _)) = edited_claims.get(claim_id) {
            before.clone()
        } else {
            let bytes = read_required(store.claim_file_path(workspace, original)?, &original.path)?;
            let canonical = render_claim_markdown(original)?;
            if bytes != canonical {
                return Err(message(format!(
                    "claim {claim_id} is not byte-canonical; refusing to rewrite signed claim content"
                )));
            }
            bytes
        };
        let after = render_claim_markdown(&edited)?;
        edited_claims.insert(claim_id.clone(), (edited, before, after));
    }
    for (claim_id, (_edited, before, after)) in edited_claims {
        if before == after {
            continue;
        }
        let claim = claims.get(&claim_id).expect("claim exists");
        let path = store.claim_file_path(workspace, claim)?;
        let relative = path
            .strip_prefix(&root)
            .map_err(|_| message(format!("claim {claim_id} resolves outside workspace")))?
            .to_string_lossy()
            .replace('\\', "/");
        targets.push(target_for_bytes(&relative, &before, &after));
        revision_targets.push(OntologyRevisionTarget {
            path: relative,
            before_sha256: transition_sha256(&before),
            before_bytes_base64: BASE64.encode(&before),
            after_sha256: transition_sha256(&after),
        });
    }

    targets.sort_by(|left, right| left.path.cmp(&right.path));
    revision_targets.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(ApplicationPlan {
        targets,
        revision: OntologyRevision {
            applied_at: at.into(),
            targets: revision_targets,
            subject_reference_digests,
        },
    })
}

fn apply_registry_change(
    registry: &mut Registry,
    change: &crate::ontology_proposal::ProposalChange,
) {
    match change.operation.as_str() {
        "add_subject" => {
            registry
                .subjects
                .entry(change.subject.clone())
                .or_insert_with(|| Subject {
                    slug: change.subject.clone(),
                    kind: change.value.clone(),
                    aliases: Vec::new(),
                    part_of: Vec::new(),
                    depends_on: Vec::new(),
                })
                .kind = change.value.clone();
        }
        "add_alias" => {
            if let Some(subject) = registry.subjects.get_mut(&change.subject) {
                if !subject.aliases.iter().any(|alias| alias == &change.value) {
                    subject.aliases.push(change.value.clone());
                    subject.aliases.sort();
                }
            }
        }
        "add_relation" => {
            if let Some(subject) = registry.subjects.get_mut(&change.subject) {
                let values = match change.field.as_str() {
                    "part_of" => Some(&mut subject.part_of),
                    "depends_on" => Some(&mut subject.depends_on),
                    _ => None,
                };
                if let Some(values) = values {
                    if !values.iter().any(|target| target == &change.value) {
                        values.push(change.value.clone());
                        values.sort();
                    }
                }
            }
        }
        _ => {}
    }
}

fn read_required(path: PathBuf, relative: &str) -> Result<Vec<u8>, ClaimError> {
    std::fs::read(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            message(format!(
                "required ontology application target {relative} is missing"
            ))
        } else {
            io_message(format!("read ontology application target {relative}"), err)
        }
    })
}

fn target_for_bytes(relative: &str, before: &[u8], after: &[u8]) -> PendingTransitionTarget {
    PendingTransitionTarget {
        path: relative.into(),
        preimage_sha256: transition_sha256(before),
        target_sha256: transition_sha256(after),
        target_bytes: after.to_vec(),
    }
}

fn target_for_created_bytes(relative: &str, after: &[u8]) -> PendingTransitionTarget {
    PendingTransitionTarget {
        path: relative.into(),
        preimage_sha256: TRANSITION_PREIMAGE_MISSING.into(),
        target_sha256: transition_sha256(after),
        target_bytes: after.to_vec(),
    }
}
