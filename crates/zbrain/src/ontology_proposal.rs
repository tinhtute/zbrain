//! Ontology proposal staging and deterministic preview. Proposals are
//! workspace-local runtime metadata under `ontology/proposals/`: they never
//! mutate `ontology/subjects.yaml`, canonical claims, or the derived index at
//! submission time.

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::boundary::{path_within, resolve_workspace_path, validate_workspace};
use crate::claims::{is_claim_id, message, ClaimError, ClaimStore, CLAIM_STATUS_APPROVED};
use crate::clock::{parse_rfc3339, rfc3339, Clock};
use crate::coordination::acquire_workspace_lock;
use crate::manifest::build_trust_input_manifest;
use crate::ontology::{
    is_subject_slug, part_of_cycle_members, Registry, Subject, WorkspaceProfile, PROFILE_PATH,
    SUBJECT_KINDS,
};
use crate::ontology_discovery::{discovery_submission_key, is_discovery_run_id, DiscoveryStore};
use crate::paths::{ensure_directory_mode, Paths, RUNTIME_DIRECTORY_MODE};

pub const PROPOSAL_SCHEMA_VERSION: &str = "zbrain.ontology-proposal/v1";
pub const PROPOSAL_STATUS_PENDING: &str = "pending";
pub const PROPOSAL_STATUS_REJECTED: &str = "rejected";
pub const PROPOSAL_STATUS_APPROVED: &str = "approved";
pub const PROPOSAL_STATUS_APPLIED: &str = "applied";
pub const PROPOSAL_STATUS_ROLLED_BACK: &str = "rolled-back";

pub const STAGE_STATUS_STAGED: &str = "staged";
pub const STAGE_STATUS_REPLAYED: &str = "replayed";
pub const STAGE_STATUS_REJECTED: &str = "rejected";
pub const STAGE_STATUS_STALE: &str = "stale";

fn is_legal_transition(from: &str, to: &str) -> bool {
    matches!(
        (from, to),
        (PROPOSAL_STATUS_PENDING, PROPOSAL_STATUS_REJECTED)
            | (PROPOSAL_STATUS_PENDING, PROPOSAL_STATUS_APPROVED)
            | (PROPOSAL_STATUS_APPROVED, PROPOSAL_STATUS_REJECTED)
            | (PROPOSAL_STATUS_APPROVED, PROPOSAL_STATUS_APPLIED)
            | (PROPOSAL_STATUS_APPLIED, PROPOSAL_STATUS_ROLLED_BACK)
    )
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProposalSource {
    pub campaign_id: String,
    pub batch_id: String,
    pub agent: String,
    pub claim_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProposalOperation {
    AddSubject {
        slug: String,
        kind: String,
        #[serde(default)]
        aliases: Vec<String>,
    },
    AddAlias {
        subject: String,
        alias: String,
    },
    AddRelation {
        subject: String,
        relation: String,
        target: String,
    },
    LinkClaim {
        claim_id: String,
        subject: String,
    },
}

/// Structured submission envelope. `base_digest` pins the trust-input state
/// the external agent inspected; replaying the exact same submission key and
/// payload is idempotent even after the workspace has since moved forward.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProposalSubmission {
    pub schema: String,
    pub submission_key: String,
    pub base_digest: String,
    pub source: ProposalSource,
    pub operations: Vec<ProposalOperation>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProposalTransition {
    pub from: String,
    pub to: String,
    pub at: String,
    pub by: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OntologyRevisionTarget {
    pub path: String,
    pub before_sha256: String,
    pub before_bytes_base64: String,
    pub after_sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OntologyRevision {
    pub applied_at: String,
    pub targets: Vec<OntologyRevisionTarget>,
    /// Raw canonical digests of unaffected approved claims that already
    /// referenced newly added subjects when the proposal was applied.
    pub subject_reference_digests: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Proposal {
    pub schema: String,
    pub id: String,
    pub workspace: String,
    pub submission_key: String,
    pub base_digest: String,
    pub digest: String,
    pub created_at: String,
    pub updated_at: String,
    pub status: String,
    pub source: ProposalSource,
    pub operations: Vec<ProposalOperation>,
    pub preview: ProposalPreview,
    pub revision: Option<OntologyRevision>,
    pub transitions: Vec<ProposalTransition>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub code: String,
    pub target: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalChange {
    pub operation: String,
    pub subject: String,
    pub field: String,
    pub value: String,
    pub claim_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProposalPreview {
    pub valid: bool,
    pub issues: Vec<ValidationIssue>,
    pub changes: Vec<ProposalChange>,
    pub noops: Vec<ProposalChange>,
    pub digest: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ProposalStageResult {
    pub status: String,
    pub proposal_id: String,
    pub digest: String,
    pub base_digest: String,
    pub preview: ProposalPreview,
}

#[derive(Clone)]
pub struct ProposalStore {
    pub paths: Paths,
    pub now: Option<std::sync::Arc<dyn Clock>>,
}

pub fn new_proposal_id() -> Result<String, std::io::Error> {
    Ok("onp_".to_string() + &crate::claims::random_hex(16)?)
}

pub fn is_proposal_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("onp_") else {
        return false;
    };
    rest.len() == 32
        && rest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn proposal_message(err: impl std::fmt::Display) -> ClaimError {
    message(err.to_string())
}

fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}

fn is_submission_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

fn is_hex_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_metadata_id(value: &str, field: &str) -> Result<(), ClaimError> {
    if value.len() > 128
        || value.bytes().any(|byte| {
            !(byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
        })
    {
        return Err(message(format!(
            "proposal source {field} must be at most 128 ASCII identifier characters"
        )));
    }
    Ok(())
}

fn issue(
    issues: &mut Vec<ValidationIssue>,
    code: &str,
    target: impl Into<String>,
    message: impl Into<String>,
) {
    issues.push(ValidationIssue {
        code: code.to_string(),
        target: target.into(),
        message: message.into(),
    });
}

fn operation_key(operation: &ProposalOperation) -> String {
    serde_json::to_string(operation).unwrap_or_default()
}

fn canonical_operations(operations: &[ProposalOperation]) -> Vec<ProposalOperation> {
    let mut seen = BTreeSet::new();
    let mut canonical = Vec::new();
    for operation in operations {
        if seen.insert(operation_key(operation)) {
            canonical.push(operation.clone());
        }
    }
    canonical.sort_by_key(operation_key);
    canonical
}

fn sorted_unique(values: &mut Vec<String>) {
    values.sort();
    values.dedup();
}

fn empty_change(operation: &str) -> ProposalChange {
    ProposalChange {
        operation: operation.to_string(),
        ..ProposalChange::default()
    }
}

fn validate_source_shape(source: &ProposalSource) -> Result<(), ClaimError> {
    validate_metadata_id(&source.campaign_id, "campaign_id")?;
    validate_metadata_id(&source.batch_id, "batch_id")?;
    validate_metadata_id(&source.agent, "agent")?;
    if !source.campaign_id.is_empty() && !is_discovery_run_id(&source.campaign_id) {
        return Err(message(
            "proposal source campaign_id must match ond_<32 lowercase hex chars>",
        ));
    }
    if source.campaign_id.is_empty() && !source.batch_id.is_empty() {
        return Err(message(
            "proposal source batch_id requires an ontology discovery campaign_id",
        ));
    }
    for claim_id in &source.claim_ids {
        if !is_claim_id(claim_id) {
            return Err(message(format!(
                "proposal source claim id {claim_id:?} must match clm_<32 lowercase hex chars"
            )));
        }
    }
    Ok(())
}

fn validate_operation_shape(operation: &ProposalOperation) -> Result<(), ClaimError> {
    match operation {
        ProposalOperation::AddSubject {
            slug,
            kind,
            aliases,
        } => {
            if slug.is_empty() || !is_subject_slug(slug) {
                return Err(message(format!(
                    "add_subject slug {slug:?} must be lowercase letters, digits and single hyphens"
                )));
            }
            if kind.is_empty() {
                return Err(message("add_subject kind is required"));
            }
            for alias in aliases {
                if alias.trim().is_empty() {
                    return Err(message("add_subject aliases must not be empty"));
                }
            }
        }
        ProposalOperation::AddAlias { subject, alias } => {
            if subject.trim().is_empty() || alias.trim().is_empty() {
                return Err(message("add_alias subject and alias are required"));
            }
        }
        ProposalOperation::AddRelation {
            subject,
            relation,
            target,
        } => {
            if subject.trim().is_empty() || target.trim().is_empty() {
                return Err(message("add_relation subject and target are required"));
            }
            if !matches!(relation.as_str(), "part_of" | "depends_on") {
                return Err(message(format!(
                    "add_relation relation {relation:?} must be part_of or depends_on"
                )));
            }
        }
        ProposalOperation::LinkClaim { claim_id, subject } => {
            if !is_claim_id(claim_id) {
                return Err(message(format!(
                    "link_claim claim id {claim_id:?} must match clm_<32 lowercase hex chars"
                )));
            }
            if subject.trim().is_empty() {
                return Err(message("link_claim subject is required"));
            }
        }
    }
    Ok(())
}

/// Digest of the exact state a proposal is based on. The trust-input
/// manifest already hashes canonical claim bytes (including unsigned
/// `zbrain.about` bytes, which claim verification digests deliberately blank);
/// the optional profile is included separately because it constrains proposal
/// validation but is not a reindex trust input.
pub fn proposal_base_digest(paths: &Paths, workspace: &str) -> Result<String, ClaimError> {
    validate_workspace(paths, workspace).map_err(ClaimError::Boundary)?;
    let manifest =
        build_trust_input_manifest(paths, workspace).map_err(|err| message(err.to_string()))?;
    let path = resolve_workspace_path(paths, workspace, PROFILE_PATH).map_err(message)?;
    let (profile_present, profile_digest) = match std::fs::symlink_metadata(&path) {
        Ok(info) => {
            if !info.file_type().is_file() {
                return Err(message(format!("{PROFILE_PATH} must be a regular file")));
            }
            if info.len() > 1 << 20 {
                return Err(message(format!("{PROFILE_PATH} exceeds 1 MiB")));
            }
            let bytes = std::fs::read(&path).map_err(ClaimError::Io)?;
            (true, hex_digest(&bytes))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (false, String::new()),
        Err(err) => return Err(ClaimError::Io(err)),
    };
    #[derive(Serialize)]
    struct BaseDigestInput<'a> {
        schema: &'a str,
        workspace: &'a str,
        trust_manifest_digest: &'a str,
        profile_present: bool,
        profile_digest: &'a str,
    }
    let encoded = serde_json::to_vec(&BaseDigestInput {
        schema: "zbrain.ontology-proposal-base/v1",
        workspace,
        trust_manifest_digest: &manifest.digest,
        profile_present,
        profile_digest: &profile_digest,
    })
    .map_err(|err| message(format!("marshal ontology proposal base: {err}")))?;
    Ok(hex_digest(&encoded))
}

fn validate_discovery_source_reference(
    paths: &Paths,
    workspace: &str,
    source: &ProposalSource,
    operations: &[ProposalOperation],
    reject_acknowledged: bool,
) -> Result<(), ClaimError> {
    if source.campaign_id.is_empty() {
        return Ok(());
    }
    let run = DiscoveryStore::new(paths.clone())
        .read_run_unlocked(workspace, &source.campaign_id)
        .map_err(|err| message(format!("unknown proposal source campaign: {err}")))?;
    if run.status == crate::ontology_discovery::DISCOVERY_STATUS_INVALIDATED {
        return Err(message(format!(
            "ontology discovery run {} is invalidated",
            source.campaign_id
        )));
    }
    let current_source_digest = proposal_base_digest(paths, workspace)?;
    if current_source_digest != run.source_digest {
        return Err(message(format!(
            "ontology discovery run {} source digest is stale",
            source.campaign_id
        )));
    }
    if source.batch_id.is_empty() {
        return Err(message(
            "ontology discovery proposal source requires batch_id",
        ));
    }
    let Some(batch) = run
        .batches
        .iter()
        .find(|batch| batch.batch_id == source.batch_id)
    else {
        return Err(message(format!(
            "proposal source batch {:?} is not part of discovery run {}",
            source.batch_id, source.campaign_id
        )));
    };
    DiscoveryStore::new(paths.clone())
        .materialize_batch(workspace, &run, batch, true)
        .map_err(|err| {
            message(format!(
                "ontology discovery batch {} checkpoint is invalid: {err}",
                source.batch_id
            ))
        })?;
    if reject_acknowledged
        && batch.status == crate::ontology_discovery::DISCOVERY_BATCH_ACKNOWLEDGED
    {
        return Err(message(format!(
            "discovery batch {} is already acknowledged",
            source.batch_id
        )));
    }
    if source.claim_ids.is_empty() {
        return Err(message(
            "ontology discovery proposal source requires at least one source claim reference",
        ));
    }
    for claim_id in &source.claim_ids {
        if !batch.claim_ids.contains(claim_id) {
            return Err(message(format!(
                "proposal source claim {claim_id} is outside discovery batch {}",
                source.batch_id
            )));
        }
    }
    for operation in operations {
        if let ProposalOperation::LinkClaim { claim_id, .. } = operation {
            if !source.claim_ids.contains(claim_id) {
                return Err(message(format!(
                    "link_claim source {claim_id} is not referenced in proposal source claim_ids"
                )));
            }
        }
    }
    Ok(())
}

/// Compute the deterministic semantic preview against the workspace's current
/// registry, profile and verified trusted claims. This function performs no
/// writes.
pub fn preview_proposal_operations(
    paths: &Paths,
    workspace: &str,
    source: &ProposalSource,
    operations: &[ProposalOperation],
) -> Result<ProposalPreview, ClaimError> {
    preview_proposal_operations_inner(paths, workspace, source, operations, true, true)
}

pub(crate) fn preview_proposal_operations_for_apply(
    paths: &Paths,
    workspace: &str,
    source: &ProposalSource,
    operations: &[ProposalOperation],
) -> Result<ProposalPreview, ClaimError> {
    preview_proposal_operations_inner(paths, workspace, source, operations, false, true)
}

/// Re-evaluate a stored proposal against the live workspace for read-only
/// review. Discovery freshness and acknowledgement decide submission/apply
/// eligibility, not whether the owner may inspect current semantic conflicts.
pub(crate) fn preview_proposal_operations_for_review(
    paths: &Paths,
    workspace: &str,
    source: &ProposalSource,
    operations: &[ProposalOperation],
) -> Result<ProposalPreview, ClaimError> {
    preview_proposal_operations_inner(paths, workspace, source, operations, false, false)
}

fn preview_proposal_operations_inner(
    paths: &Paths,
    workspace: &str,
    source: &ProposalSource,
    operations: &[ProposalOperation],
    reject_acknowledged: bool,
    validate_discovery_reference: bool,
) -> Result<ProposalPreview, ClaimError> {
    validate_workspace(paths, workspace).map_err(ClaimError::Boundary)?;
    validate_source_shape(source)?;
    for operation in operations {
        validate_operation_shape(operation)?;
    }
    let registry = Registry::load(paths, workspace)?;
    let profile = WorkspaceProfile::load(paths, workspace)?;
    let scan = ClaimStore::new(paths.clone()).scan_workspace_trusted(workspace)?;
    if !scan.invalid.is_empty() {
        return Err(message(format!(
            "workspace has {} invalid canonical claim(s); repair them before staging ontology proposals",
            scan.invalid.len()
        )));
    }
    if validate_discovery_reference {
        validate_discovery_source_reference(
            paths,
            workspace,
            source,
            operations,
            reject_acknowledged,
        )?;
    }
    Ok(preview_from_state(
        &registry,
        &profile,
        &scan
            .claims
            .iter()
            .filter(|claim| claim.status == CLAIM_STATUS_APPROVED)
            .map(|claim| (claim.id.clone(), claim.about.clone()))
            .collect(),
        source,
        operations,
    ))
}

fn preview_from_state(
    registry: &Registry,
    profile: &WorkspaceProfile,
    trusted_about: &BTreeMap<String, Vec<String>>,
    source: &ProposalSource,
    operations: &[ProposalOperation],
) -> ProposalPreview {
    let mut issues = Vec::new();
    if !registry.problems.is_empty() {
        issue(
            &mut issues,
            "invalid_registry",
            "ontology/subjects.yaml",
            format!(
                "registry has {} existing problem(s); repair it before staging proposals",
                registry.problems.len()
            ),
        );
    }
    if !profile.problems.is_empty() {
        issue(
            &mut issues,
            "invalid_profile",
            "ontology/profile.yaml",
            format!(
                "workspace profile has {} existing problem(s); repair it before staging proposals",
                profile.problems.len()
            ),
        );
    }
    for claim_id in &source.claim_ids {
        if !trusted_about.contains_key(claim_id) {
            issue(
                &mut issues,
                "unknown_source_claim",
                claim_id.clone(),
                format!(
                    "source claim {claim_id} is not a verified trusted claim in this workspace"
                ),
            );
        }
    }

    let operations = canonical_operations(operations);
    let mut subjects = registry.subjects.clone();
    let mut alias_owners: BTreeMap<String, String> = BTreeMap::new();
    for subject in subjects.values() {
        for alias in &subject.aliases {
            alias_owners.insert(normalize(alias), subject.slug.clone());
        }
    }
    let mut add_subjects: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    let mut alias_additions: BTreeSet<(String, String)> = BTreeSet::new();
    let mut relations: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut claim_links: BTreeSet<(String, String)> = BTreeSet::new();

    for operation in &operations {
        match operation {
            ProposalOperation::AddSubject {
                slug,
                kind,
                aliases,
            } => {
                let slug = slug.clone();
                let aliases = aliases
                    .iter()
                    .map(|alias| normalize(alias))
                    .collect::<Vec<_>>();
                if let Some((existing_kind, existing_aliases)) = add_subjects.get(&slug) {
                    if existing_kind != kind || *existing_aliases != aliases {
                        issue(
                            &mut issues,
                            "duplicate_subject_operation",
                            slug.clone(),
                            format!("subject {slug} is added more than once with different fields"),
                        );
                    }
                    continue;
                }
                if alias_owners.contains_key(&slug) {
                    issue(
                        &mut issues,
                        "subject_alias_collision",
                        slug.clone(),
                        format!("subject slug {slug} collides with an existing alias"),
                    );
                    continue;
                }
                if subjects.contains_key(&slug) {
                    issue(
                        &mut issues,
                        "subject_exists",
                        slug.clone(),
                        format!("subject {slug} already exists"),
                    );
                    continue;
                }
                if !SUBJECT_KINDS.contains(&kind.as_str()) {
                    issue(
                        &mut issues,
                        "invalid_kind",
                        slug.clone(),
                        format!(
                            "subject kind {kind:?} is not one of {}",
                            SUBJECT_KINDS.join(", ")
                        ),
                    );
                    continue;
                }
                if !profile.allows_kind(kind) {
                    issue(
                        &mut issues,
                        "kind_not_allowed",
                        slug.clone(),
                        format!("workspace profile does not allow subject kind {kind:?}"),
                    );
                    continue;
                }
                add_subjects.insert(slug.clone(), (kind.clone(), aliases.clone()));
                subjects.insert(
                    slug.clone(),
                    Subject {
                        slug: slug.clone(),
                        kind: kind.clone(),
                        ..Subject::default()
                    },
                );
                for alias in aliases {
                    alias_additions.insert((slug.clone(), alias));
                }
            }
            ProposalOperation::AddAlias { subject, alias } => {
                alias_additions.insert((normalize(subject), normalize(alias)));
            }
            ProposalOperation::AddRelation {
                subject,
                relation,
                target,
            } => {
                relations.insert((normalize(subject), relation.clone(), normalize(target)));
            }
            ProposalOperation::LinkClaim { claim_id, subject } => {
                claim_links.insert((claim_id.clone(), normalize(subject)));
            }
        }
    }

    let mut changes = Vec::new();
    let mut noops = Vec::new();
    for (slug, (kind, _)) in &add_subjects {
        let mut change = empty_change("add_subject");
        change.subject = slug.clone();
        change.field = "kind".into();
        change.value = kind.clone();
        changes.push(change);
    }

    let mut remaining_aliases = alias_additions;
    loop {
        let mut deferred_aliases = BTreeSet::new();
        let mut consumed_any = false;
        for (subject_input, alias) in remaining_aliases {
            let Some(subject) = resolve_subject(&subjects, &alias_owners, &subject_input) else {
                deferred_aliases.insert((subject_input, alias));
                continue;
            };
            consumed_any = true;
            let mut change = empty_change("add_alias");
            change.subject = subject.clone();
            change.field = "aliases".into();
            change.value = alias.clone();
            if alias == subject {
                noops.push(change);
                continue;
            }
            if subjects.contains_key(&alias) && alias != subject {
                issue(
                    &mut issues,
                    "alias_collision",
                    alias.clone(),
                    format!("alias {alias:?} collides with subject slug {alias}"),
                );
                continue;
            }
            match alias_owners.get(&alias) {
                Some(owner) if *owner == subject => {
                    noops.push(change);
                }
                Some(owner) => {
                    issue(
                        &mut issues,
                        "alias_collision",
                        alias.clone(),
                        format!("alias {alias:?} is already owned by subject {owner}"),
                    );
                }
                None => {
                    alias_owners.insert(alias.clone(), subject.clone());
                    if let Some(entry) = subjects.get_mut(&subject) {
                        entry.aliases.push(alias);
                        sorted_unique(&mut entry.aliases);
                    }
                    changes.push(change);
                }
            }
        }
        if deferred_aliases.is_empty() {
            break;
        }
        if !consumed_any {
            for (subject_input, _alias) in deferred_aliases {
                issue(
                    &mut issues,
                    "unknown_subject",
                    subject_input.clone(),
                    format!("alias target subject {subject_input:?} does not exist"),
                );
            }
            break;
        }
        remaining_aliases = deferred_aliases;
    }

    for (subject_input, relation, target_input) in relations {
        let Some(subject) = resolve_subject(&subjects, &alias_owners, &subject_input) else {
            issue(
                &mut issues,
                "unknown_subject",
                subject_input.clone(),
                format!("relation subject {subject_input:?} does not exist"),
            );
            continue;
        };
        let Some(target) = resolve_subject(&subjects, &alias_owners, &target_input) else {
            issue(
                &mut issues,
                "unknown_relation_target",
                target_input.clone(),
                format!("relation target {target_input:?} does not exist"),
            );
            continue;
        };
        let mut change = empty_change("add_relation");
        change.subject = subject.clone();
        change.field = relation.clone();
        change.value = target.clone();
        if subject == target {
            issue(
                &mut issues,
                "self_relation",
                subject.clone(),
                format!("subject {subject} cannot be {relation} itself"),
            );
            continue;
        }
        let entry = subjects.get_mut(&subject).expect("resolved subject exists");
        let values = if relation == "part_of" {
            &mut entry.part_of
        } else {
            &mut entry.depends_on
        };
        if values.contains(&target) {
            noops.push(change);
        } else {
            values.push(target);
            sorted_unique(values);
            changes.push(change);
        }
    }

    for slug in part_of_cycle_members(&subjects) {
        issue(
            &mut issues,
            "part_of_cycle",
            slug.clone(),
            format!("subject {slug} would be on a part_of cycle"),
        );
    }

    let mut linked_claim_subjects = BTreeSet::new();
    for (claim_id, subject_input) in claim_links {
        let Some(subject) = resolve_subject(&subjects, &alias_owners, &subject_input) else {
            issue(
                &mut issues,
                "unknown_subject",
                subject_input.clone(),
                format!("claim link subject {subject_input:?} does not exist"),
            );
            continue;
        };
        let mut change = empty_change("link_claim");
        change.claim_id = claim_id.clone();
        change.subject = subject.clone();
        change.field = "about".into();
        change.value = subject.clone();
        let Some(about) = trusted_about.get(&claim_id) else {
            issue(
                &mut issues,
                "unknown_claim",
                claim_id.clone(),
                format!("claim {claim_id} is not a verified trusted claim in this workspace"),
            );
            continue;
        };
        if !linked_claim_subjects.insert((claim_id.clone(), subject.clone())) {
            noops.push(change);
            continue;
        }
        let already_linked = about.iter().any(|existing| {
            resolve_subject(&subjects, &alias_owners, &normalize(existing))
                .is_some_and(|resolved| resolved == subject)
        });
        if already_linked {
            noops.push(change);
        } else {
            changes.push(change);
        }
    }

    sort_changes(&mut changes);
    sort_changes(&mut noops);
    issues.sort_by(|left, right| {
        (&left.code, &left.target, &left.message).cmp(&(&right.code, &right.target, &right.message))
    });
    issues.dedup();
    let valid = issues.is_empty();
    let digest = preview_digest(valid, &issues, &changes, &noops, &operations);
    ProposalPreview {
        valid,
        issues,
        changes,
        noops,
        digest,
    }
}

fn change_sort_key(change: &ProposalChange) -> (String, String, String, String, String) {
    let target = if change.claim_id.is_empty() {
        change.subject.clone()
    } else {
        change.claim_id.clone()
    };
    (
        target,
        change.field.clone(),
        change.value.clone(),
        change.operation.clone(),
        change.subject.clone(),
    )
}

fn sort_changes(changes: &mut [ProposalChange]) {
    changes.sort_by_key(change_sort_key);
}

fn resolve_subject(
    subjects: &BTreeMap<String, Subject>,
    aliases: &BTreeMap<String, String>,
    value: &str,
) -> Option<String> {
    let value = normalize(value);
    if subjects.contains_key(&value) {
        return Some(value);
    }
    aliases.get(&value).cloned()
}

fn preview_digest(
    valid: bool,
    issues: &[ValidationIssue],
    changes: &[ProposalChange],
    noops: &[ProposalChange],
    operations: &[ProposalOperation],
) -> String {
    #[derive(Serialize)]
    struct DigestInput<'a> {
        valid: bool,
        issues: &'a [ValidationIssue],
        changes: &'a [ProposalChange],
        noops: &'a [ProposalChange],
        operations: &'a [ProposalOperation],
    }
    let canonical_operations = canonical_operations(operations);
    let encoded = serde_json::to_vec(&DigestInput {
        valid,
        issues,
        changes,
        noops,
        operations: &canonical_operations,
    })
    .unwrap_or_default();
    hex_digest(&encoded)
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(bytes);
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Serialize)]
struct ProposalDigestInput<'a> {
    schema: &'a str,
    workspace: &'a str,
    submission_key: &'a str,
    base_digest: &'a str,
    source: &'a ProposalSource,
    operations: &'a [ProposalOperation],
}

pub fn proposal_digest(
    workspace: &str,
    submission_key: &str,
    base_digest: &str,
    source: &ProposalSource,
    operations: &[ProposalOperation],
) -> String {
    let canonical = canonical_operations(operations);
    let encoded = serde_json::to_vec(&ProposalDigestInput {
        schema: PROPOSAL_SCHEMA_VERSION,
        workspace,
        submission_key,
        base_digest,
        source,
        operations: &canonical,
    })
    .unwrap_or_default();
    hex_digest(&encoded)
}

impl Proposal {
    pub fn digest(&self) -> String {
        proposal_digest(
            &self.workspace,
            &self.submission_key,
            &self.base_digest,
            &self.source,
            &self.operations,
        )
    }
}

pub(crate) fn encode_proposal_json(proposal: &Proposal) -> Result<Vec<u8>, ClaimError> {
    let mut encoded = serde_json::to_vec_pretty(proposal)
        .map_err(|err| message(format!("marshal ontology proposal {}: {err}", proposal.id)))?;
    encoded.push(b'\n');
    Ok(encoded)
}

impl ProposalStore {
    pub fn new(paths: Paths) -> Self {
        Self { paths, now: None }
    }

    pub fn with_clock(paths: Paths, now: std::sync::Arc<dyn Clock>) -> Self {
        Self {
            paths,
            now: Some(now),
        }
    }

    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        match &self.now {
            Some(clock) => clock.now(),
            None => chrono::Utc::now(),
        }
    }

    /// Validates, previews and durably stages one proposal. Semantic conflicts
    /// and stale bases return structured non-staged results; only valid
    /// proposals are written.
    pub fn stage_proposal(
        &self,
        workspace: &str,
        submission: &ProposalSubmission,
    ) -> Result<ProposalStageResult, ClaimError> {
        validate_workspace(&self.paths, workspace).map_err(ClaimError::Boundary)?;
        if submission.schema != PROPOSAL_SCHEMA_VERSION {
            return Err(message(format!(
                "proposal schema {:?} must be {:?}",
                submission.schema, PROPOSAL_SCHEMA_VERSION
            )));
        }
        if !is_submission_key(&submission.submission_key) {
            return Err(message(
                "proposal submission_key must be 1-128 ASCII identifier characters",
            ));
        }
        if !is_hex_digest(&submission.base_digest) {
            return Err(message(
                "proposal base_digest must be a 64-character hex digest",
            ));
        }
        if submission.operations.is_empty() {
            return Err(message("proposal requires at least one operation"));
        }
        validate_source_shape(&submission.source)?;
        let discovery_key_prefix = "ontology-discovery:";
        if submission.source.campaign_id.is_empty()
            && submission.submission_key.starts_with(discovery_key_prefix)
        {
            return Err(message(
                "ontology-discovery submission keys require discovery source references",
            ));
        }
        if !submission.source.campaign_id.is_empty()
            && submission.submission_key
                != discovery_submission_key(
                    &submission.source.campaign_id,
                    &submission.source.batch_id,
                )
        {
            return Err(message(
                "discovery proposal submission_key must be ontology-discovery:<run_id>:<batch_id>",
            ));
        }
        for operation in &submission.operations {
            validate_operation_shape(operation)?;
        }

        let _lock =
            acquire_workspace_lock(&self.paths, workspace, true).map_err(proposal_message)?;
        crate::transition::check_pending_transition_unlocked(&self.paths, workspace).map_err(
            |err| {
                message(format!(
                    "cannot stage ontology proposal during pending transition: {err}"
                ))
            },
        )?;
        let submission_digest = proposal_digest(
            workspace,
            &submission.submission_key,
            &submission.base_digest,
            &submission.source,
            &submission.operations,
        );
        if let Some(existing) =
            self.find_by_submission_key_unlocked(workspace, &submission.submission_key)?
        {
            if existing.digest() == submission_digest {
                return Ok(ProposalStageResult {
                    status: STAGE_STATUS_REPLAYED.into(),
                    proposal_id: existing.id.clone(),
                    digest: submission_digest,
                    base_digest: existing.base_digest.clone(),
                    preview: existing.preview.clone(),
                });
            }
            return Err(message(format!(
                "proposal submission key {:?} was already used with a different payload",
                submission.submission_key
            )));
        }
        validate_discovery_source_reference(
            &self.paths,
            workspace,
            &submission.source,
            &submission.operations,
            false,
        )?;

        let current_base_digest = proposal_base_digest(&self.paths, workspace)?;
        if current_base_digest != submission.base_digest {
            return Ok(ProposalStageResult {
                status: STAGE_STATUS_STALE.into(),
                digest: submission_digest,
                base_digest: current_base_digest,
                ..ProposalStageResult::default()
            });
        }

        let preview = preview_proposal_operations(
            &self.paths,
            workspace,
            &submission.source,
            &submission.operations,
        )?;
        if !preview.valid {
            return Ok(ProposalStageResult {
                status: STAGE_STATUS_REJECTED.into(),
                digest: submission_digest,
                base_digest: submission.base_digest.clone(),
                preview,
                ..ProposalStageResult::default()
            });
        }

        let id = new_proposal_id().map_err(ClaimError::Io)?;
        let now = rfc3339(self.now());
        let proposal = Proposal {
            schema: PROPOSAL_SCHEMA_VERSION.into(),
            id,
            workspace: workspace.into(),
            submission_key: submission.submission_key.clone(),
            base_digest: submission.base_digest.clone(),
            digest: submission_digest.clone(),
            created_at: now.clone(),
            updated_at: now,
            status: PROPOSAL_STATUS_PENDING.into(),
            source: submission.source.clone(),
            operations: submission.operations.clone(),
            preview: preview.clone(),
            revision: None,
            transitions: Vec::new(),
        };
        self.write_proposal_unlocked(workspace, &proposal)?;
        Ok(ProposalStageResult {
            status: STAGE_STATUS_STAGED.into(),
            proposal_id: proposal.id,
            digest: submission_digest,
            base_digest: submission.base_digest.clone(),
            preview,
        })
    }

    pub fn read_proposal(
        &self,
        workspace: &str,
        proposal_id: &str,
    ) -> Result<Proposal, ClaimError> {
        let _lock =
            acquire_workspace_lock(&self.paths, workspace, false).map_err(proposal_message)?;
        self.read_proposal_unlocked(workspace, proposal_id)
    }

    pub fn list_proposals(&self, workspace: &str) -> Result<Vec<Proposal>, ClaimError> {
        let _lock =
            acquire_workspace_lock(&self.paths, workspace, false).map_err(proposal_message)?;
        self.list_proposals_unlocked(workspace)
    }

    /// Internal lifecycle transition used by owner review/application. It is
    /// deliberately not exposed through MCP.
    pub fn transition_proposal(
        &self,
        workspace: &str,
        proposal_id: &str,
        to: &str,
        by: &str,
    ) -> Result<Proposal, ClaimError> {
        let _lock =
            acquire_workspace_lock(&self.paths, workspace, true).map_err(proposal_message)?;
        self.transition_proposal_unlocked(workspace, proposal_id, to, by)
    }

    pub(crate) fn transition_proposal_unlocked(
        &self,
        workspace: &str,
        proposal_id: &str,
        to: &str,
        by: &str,
    ) -> Result<Proposal, ClaimError> {
        let mut proposal = self.read_proposal_unlocked(workspace, proposal_id)?;
        let allowed = is_legal_transition(proposal.status.as_str(), to);
        if !allowed {
            return Err(message(format!(
                "proposal {proposal_id} cannot transition from {} to {to}",
                proposal.status
            )));
        }
        let at = rfc3339(self.now());
        proposal.transitions.push(ProposalTransition {
            from: proposal.status.clone(),
            to: to.into(),
            at: at.clone(),
            by: by.into(),
        });
        proposal.status = to.into();
        proposal.updated_at = at;
        self.write_proposal_unlocked(workspace, &proposal)?;
        Ok(proposal)
    }

    fn proposals_directory(&self, workspace: &str) -> Result<(PathBuf, PathBuf), ClaimError> {
        let root = validate_workspace(&self.paths, workspace).map_err(ClaimError::Boundary)?;
        let directory = root.join("ontology/proposals");
        validate_proposals_directory(&root, &directory)?;
        Ok((root, directory))
    }

    fn proposal_path(&self, workspace: &str, proposal_id: &str) -> Result<PathBuf, ClaimError> {
        if !is_proposal_id(proposal_id) {
            return Err(message(
                "proposal id must match onp_<32 lowercase hex chars>",
            ));
        }
        let (_root, directory) = self.proposals_directory(workspace)?;
        let path = directory.join(format!("{proposal_id}.json"));
        crate::approval::validate_workspace_control_file(&path).map_err(ClaimError::Io)?;
        Ok(path)
    }

    pub(crate) fn read_proposal_unlocked(
        &self,
        workspace: &str,
        proposal_id: &str,
    ) -> Result<Proposal, ClaimError> {
        let path = self.proposal_path(workspace, proposal_id)?;
        let contents = std::fs::read(&path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                proposal_message(format!(
                    "ontology proposal {proposal_id} not found in workspace {workspace:?}"
                ))
            } else {
                ClaimError::Io(err)
            }
        })?;
        let malformed = |cause: String| {
            proposal_message(format!(
                "ontology proposal file {} is malformed ({cause}); refusing to discard it",
                path.display()
            ))
        };
        let proposal: Proposal =
            serde_json::from_slice(&contents).map_err(|err| malformed(err.to_string()))?;
        validate_proposal_file(&proposal, workspace, proposal_id)
            .map_err(|err| malformed(err.to_string()))?;
        Ok(proposal)
    }

    fn write_proposal_unlocked(
        &self,
        workspace: &str,
        proposal: &Proposal,
    ) -> Result<(), ClaimError> {
        validate_proposal_file(proposal, workspace, &proposal.id).map_err(|err| {
            message(format!(
                "ontology proposal {} is invalid: {err}",
                proposal.id
            ))
        })?;
        let path = self.proposal_path(workspace, &proposal.id)?;
        ensure_directory_mode(
            path.parent().expect("proposal path has parent"),
            RUNTIME_DIRECTORY_MODE,
        )
        .map_err(|err| message(format!("create ontology proposals directory: {err}")))?;
        let encoded = encode_proposal_json(proposal)?;
        crate::approval::write_atomic_json(&path, &encoded, &proposal.id, "ontology proposal")
    }

    pub(crate) fn list_proposals_unlocked(
        &self,
        workspace: &str,
    ) -> Result<Vec<Proposal>, ClaimError> {
        let (_root, directory) = self.proposals_directory(workspace)?;
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(ClaimError::Io(err)),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry.map_err(ClaimError::Io)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".json") else {
                continue;
            };
            if is_proposal_id(id) {
                ids.push(id.to_string());
            }
        }
        ids.sort();
        let mut proposals = Vec::new();
        for id in ids {
            proposals.push(self.read_proposal_unlocked(workspace, &id)?);
        }
        Ok(proposals)
    }

    fn find_by_submission_key_unlocked(
        &self,
        workspace: &str,
        submission_key: &str,
    ) -> Result<Option<Proposal>, ClaimError> {
        for proposal in self.list_proposals_unlocked(workspace)? {
            if proposal.submission_key == submission_key {
                return Ok(Some(proposal));
            }
        }
        Ok(None)
    }
}

fn validate_proposals_directory(
    root: &std::path::Path,
    directory: &std::path::Path,
) -> Result<(), ClaimError> {
    let info = match std::fs::symlink_metadata(directory) {
        Ok(info) => info,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(source) => return Err(ClaimError::Io(source)),
    };
    if info.file_type().is_symlink() {
        return Err(message(
            "ontology proposals directory must not be a symlink",
        ));
    }
    if !info.is_dir() {
        return Err(message("ontology proposals path is not a directory"));
    }
    let resolved = std::fs::canonicalize(directory).map_err(ClaimError::Io)?;
    let resolved = crate::paths::absolute(&resolved).map_err(ClaimError::Io)?;
    if !path_within(root, &resolved) {
        return Err(message(
            "ontology proposals directory resolves outside workspace",
        ));
    }
    Ok(())
}

fn validate_proposal_file(
    proposal: &Proposal,
    workspace: &str,
    expected_id: &str,
) -> Result<(), ClaimError> {
    if proposal.schema != PROPOSAL_SCHEMA_VERSION {
        return Err(message(format!(
            "schema {:?} must be {:?}",
            proposal.schema, PROPOSAL_SCHEMA_VERSION
        )));
    }
    if !is_proposal_id(&proposal.id) || proposal.id != expected_id {
        return Err(message(format!(
            "id {:?} must match the requested proposal id {expected_id:?}",
            proposal.id
        )));
    }
    if proposal.workspace != workspace {
        return Err(message(format!(
            "workspace {:?} must be {workspace:?}",
            proposal.workspace
        )));
    }
    if !is_submission_key(&proposal.submission_key) {
        return Err(message("submission_key is invalid"));
    }
    if !is_hex_digest(&proposal.base_digest) {
        return Err(message("base_digest is invalid"));
    }
    parse_rfc3339(&proposal.created_at)
        .map_err(|err| message(format!("created_at must be RFC3339: {err}")))?;
    parse_rfc3339(&proposal.updated_at)
        .map_err(|err| message(format!("updated_at must be RFC3339: {err}")))?;
    if !matches!(
        proposal.status.as_str(),
        PROPOSAL_STATUS_PENDING
            | PROPOSAL_STATUS_REJECTED
            | PROPOSAL_STATUS_APPROVED
            | PROPOSAL_STATUS_APPLIED
            | PROPOSAL_STATUS_ROLLED_BACK
    ) {
        return Err(message(format!(
            "status {:?} is not supported",
            proposal.status
        )));
    }
    validate_source_shape(&proposal.source)?;
    if proposal.digest != proposal.digest() {
        return Err(message(
            "proposal digest does not match its submission contents",
        ));
    }
    if proposal.preview.digest
        != preview_digest(
            proposal.preview.valid,
            &proposal.preview.issues,
            &proposal.preview.changes,
            &proposal.preview.noops,
            &proposal.operations,
        )
    {
        return Err(message(
            "preview digest does not match its deterministic contents",
        ));
    }
    if proposal.operations.is_empty() {
        return Err(message("proposal must contain at least one operation"));
    }
    for operation in &proposal.operations {
        validate_operation_shape(operation)?;
    }
    let mut last_to = PROPOSAL_STATUS_PENDING;
    for transition in &proposal.transitions {
        if transition.from != last_to {
            return Err(message("transitions are not a contiguous lifecycle chain"));
        }
        if !matches!(
            transition.to.as_str(),
            PROPOSAL_STATUS_REJECTED
                | PROPOSAL_STATUS_APPROVED
                | PROPOSAL_STATUS_APPLIED
                | PROPOSAL_STATUS_ROLLED_BACK
        ) {
            return Err(message(format!(
                "transition target {:?} is not supported",
                transition.to
            )));
        }
        if !is_legal_transition(&transition.from, &transition.to) {
            return Err(message(format!(
                "transition from {} to {} is not a legal lifecycle edge",
                transition.from, transition.to
            )));
        }
        parse_rfc3339(&transition.at)
            .map_err(|err| message(format!("transition timestamp must be RFC3339: {err}")))?;
        if transition.by.trim().is_empty() {
            return Err(message("transition actor must not be empty"));
        }
        last_to = &transition.to;
    }
    if *last_to != proposal.status {
        return Err(message("final transition does not match proposal status"));
    }
    if proposal.status == PROPOSAL_STATUS_PENDING && !proposal.transitions.is_empty() {
        return Err(message("pending proposal must not have transitions"));
    }
    Ok(())
}
