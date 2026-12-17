//! ontology.rs — the workspace subject registry, `ontology/subjects.yaml`
//! (slim graph phase 1). Subjects are the hubs that claims point at through
//! `zbrain.about`; an alias resolves to its subject. The registry lives
//! outside `wiki/` and is advisory in phase 1: a malformed entry is reported
//! in [`Registry::problems`] and skipped, never failing a rebuild.

use std::collections::{BTreeMap, BTreeSet};

use yaml_rust2::Yaml;

use crate::boundary::{resolve_workspace_path, validate_workspace};
use crate::claims::{message, ClaimError};
use crate::paths::Paths;

/// Workspace-relative registry path.
pub const SUBJECTS_PATH: &str = "ontology/subjects.yaml";
pub const REGISTRY_VERSION: i64 = 1;
pub const SUBJECT_KINDS: [&str; 6] = ["system", "component", "concept", "tool", "team", "project"];
pub(crate) const MAX_REGISTRY_BYTES: u64 = 1 << 20;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Subject {
    pub slug: String,
    pub kind: String,
    pub aliases: Vec<String>,
    pub part_of: Vec<String>,
    pub depends_on: Vec<String>,
}

/// Links as written, before the cross-entry checks.
#[derive(Default)]
struct RawLinks {
    aliases: Vec<String>,
    part_of: Vec<String>,
    depends_on: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Registry {
    /// Valid subjects by slug.
    pub subjects: BTreeMap<String, Subject>,
    /// Problems found while loading, as `subjects.yaml: ...` strings.
    pub problems: Vec<String>,
    lookup: BTreeMap<String, String>,
}

fn yaml_double_quoted(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('\"');
    out
}

fn yaml_string_list(values: &[String], indent: &str) -> String {
    if values.is_empty() {
        return " []\n".into();
    }
    let mut out = String::from("\n");
    for value in values {
        out.push_str(indent);
        out.push_str("- ");
        out.push_str(&yaml_double_quoted(value));
        out.push('\n');
    }
    out
}

/// Deterministic canonical YAML representation used by owner-approved
/// ontology application. Slugs and kinds are already restricted scalar
/// vocabularies; free-form aliases are double-quoted so arbitrary unicode and
/// whitespace round-trip through the parser.
pub fn render_registry(registry: &Registry) -> String {
    let mut out = String::from("version: 1\n");
    if registry.subjects.is_empty() {
        out.push_str("subjects: {}\n");
        return out;
    }
    out.push_str("subjects:\n");
    for subject in registry.subjects.values() {
        out.push_str("  ");
        out.push_str(&yaml_double_quoted(&subject.slug));
        out.push_str(":\n");
        if !subject.kind.is_empty() {
            out.push_str("    kind: ");
            out.push_str(&subject.kind);
            out.push('\n');
        }
        if !subject.aliases.is_empty() {
            out.push_str("    aliases:");
            out.push_str(&yaml_string_list(&subject.aliases, "      "));
        }
        if !subject.part_of.is_empty() {
            out.push_str("    part_of:");
            out.push_str(&yaml_string_list(&subject.part_of, "      "));
        }
        if !subject.depends_on.is_empty() {
            out.push_str("    depends_on:");
            out.push_str(&yaml_string_list(&subject.depends_on, "      "));
        }
    }
    out
}

impl Registry {
    /// Loads the workspace registry. A missing file is an empty registry; a
    /// symlink, a non-file, or an oversized file is an error.
    pub fn load(paths: &Paths, workspace: &str) -> Result<Registry, ClaimError> {
        let path = resolve_workspace_path(paths, workspace, SUBJECTS_PATH).map_err(message)?;
        let info = match std::fs::symlink_metadata(&path) {
            Ok(info) => info,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Registry::default())
            }
            Err(err) => return Err(ClaimError::Io(err)),
        };
        if !info.file_type().is_file() {
            return Err(message(format!("{SUBJECTS_PATH} must be a regular file")));
        }
        if info.len() > MAX_REGISTRY_BYTES {
            return Err(message(format!(
                "{SUBJECTS_PATH} exceeds {MAX_REGISTRY_BYTES} bytes"
            )));
        }
        Ok(Registry::parse(&std::fs::read(&path)?))
    }

    /// Loads the registry exactly as index publication interprets it: a
    /// symlinked registry is ignored rather than trusted, while other invalid
    /// shapes still fail closed.
    pub fn load_indexed(paths: &Paths, workspace: &str) -> Result<Registry, ClaimError> {
        let root = validate_workspace(paths, workspace).map_err(ClaimError::Boundary)?;
        let path = root.join(SUBJECTS_PATH);
        if std::fs::symlink_metadata(&path)
            .map(|info| info.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Ok(Registry::default());
        }
        Self::load(paths, workspace)
    }

    /// Parses registry bytes. Never fails: each problem is recorded and the
    /// offending entry (or the whole file, when unreadable) is skipped.
    pub fn parse(bytes: &[u8]) -> Registry {
        let mut registry = Registry::default();
        let document = match crate::yaml::de::document(bytes) {
            Ok(document) => document,
            Err(err) => {
                registry.problem(format!("cannot be parsed: {err}"));
                return registry;
            }
        };
        match document.get("version") {
            Some(Yaml::Integer(REGISTRY_VERSION)) => {}
            other => {
                registry.problem(format!(
                    "version must be {REGISTRY_VERSION}, got {}",
                    other.map(describe).unwrap_or_else(|| "nothing".into())
                ));
                return registry;
            }
        }
        for key in document.keys() {
            if key != "version" && key != "subjects" {
                registry.problem(format!("unknown top-level field {key:?}"));
            }
        }
        let entries = match document.get("subjects") {
            None | Some(Yaml::Null) => return registry,
            Some(Yaml::Hash(hash)) => hash.clone(),
            Some(other) => {
                registry.problem(format!(
                    "subjects must be a mapping, got {}",
                    describe(other)
                ));
                return registry;
            }
        };

        // Pass 1: slugs and scalar fields.
        let mut raw_links: BTreeMap<String, RawLinks> = BTreeMap::new();
        for (key, value) in entries {
            let Yaml::String(slug) = key else {
                registry.problem(format!("subject key {} must be a string", describe(&key)));
                continue;
            };
            if !is_subject_slug(&slug) {
                registry.problem(format!(
                    "subject {slug:?} must be lowercase letters, digits and single hyphens"
                ));
                continue;
            }
            let fields = match value {
                Yaml::Null => Default::default(),
                Yaml::Hash(hash) => hash,
                other => {
                    registry.problem(format!(
                        "subject {slug:?} must be a mapping, got {}",
                        describe(&other)
                    ));
                    continue;
                }
            };
            let mut subject = Subject {
                slug: slug.clone(),
                ..Subject::default()
            };
            let mut lists = RawLinks::default();
            for (field, value) in fields {
                let name = match field {
                    Yaml::String(name) => name,
                    other => {
                        registry.problem(format!(
                            "subject {slug:?} field {} must be a string",
                            describe(&other)
                        ));
                        continue;
                    }
                };
                match (name.as_str(), &value) {
                    ("kind", Yaml::String(kind)) => {
                        if SUBJECT_KINDS.contains(&kind.as_str()) {
                            subject.kind = kind.clone();
                        } else {
                            registry.problem(format!(
                                "subject {slug:?} kind {kind:?} is not one of {}",
                                SUBJECT_KINDS.join(", ")
                            ));
                        }
                    }
                    ("aliases", _) | ("part_of", _) | ("depends_on", _) => {
                        match string_or_list(&value) {
                            Some(values) => {
                                let normalized = values.iter().map(|v| normalize(v)).collect();
                                match name.as_str() {
                                    "aliases" => lists.aliases = normalized,
                                    "part_of" => lists.part_of = normalized,
                                    _ => lists.depends_on = normalized,
                                }
                            }
                            None => registry.problem(format!(
                                "subject {slug:?} {name} must be a string or a list of strings"
                            )),
                        }
                    }
                    _ => registry.problem(format!("subject {slug:?} has unknown field {name:?}")),
                }
            }
            raw_links.insert(slug.clone(), lists);
            registry.subjects.insert(slug, subject);
        }

        // Pass 2: an alias may not collide with a slug or another subject's
        // alias. A collision has no winner: every colliding entry is dropped
        // (the alias from every subject, and a colliding slug stops resolving),
        // so a dropped name can only move an answer toward gap.
        let slugs: BTreeSet<String> = registry.subjects.keys().cloned().collect();
        let mut alias_owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (slug, links) in &raw_links {
            for alias in &links.aliases {
                if alias.is_empty() {
                    registry.problem(format!("subject {slug:?} has an empty alias"));
                } else if alias != slug {
                    alias_owners
                        .entry(alias.clone())
                        .or_default()
                        .insert(slug.clone());
                }
            }
        }
        let mut alias_owner: BTreeMap<String, String> = BTreeMap::new();
        let mut unresolvable_slugs: BTreeSet<String> = BTreeSet::new();
        for (alias, owners) in alias_owners {
            let owners_list = owners.iter().cloned().collect::<Vec<_>>().join(", ");
            if slugs.contains(&alias) {
                registry.problem(format!(
                    "alias {alias:?} of {owners_list} collides with subject {alias:?}; the alias is dropped and {alias:?} no longer resolves"
                ));
                unresolvable_slugs.insert(alias);
            } else if owners.len() > 1 {
                registry.problem(format!(
                    "alias {alias:?} collides across subjects {owners_list}; dropped from all of them"
                ));
            } else {
                let owner = owners.into_iter().next().expect("one owner");
                alias_owner.insert(alias, owner);
            }
        }
        for (alias, slug) in &alias_owner {
            if let Some(subject) = registry.subjects.get_mut(slug) {
                subject.aliases.push(alias.clone());
            }
        }

        // Pass 3: links must name known subjects; part_of may not cycle.
        for (slug, links) in &raw_links {
            for (field, targets) in [
                ("part_of", &links.part_of),
                ("depends_on", &links.depends_on),
            ] {
                for target in targets {
                    if target == slug || !slugs.contains(target) {
                        registry.problem(format!(
                            "subject {slug:?} {field} {target:?} is not another registry subject"
                        ));
                        continue;
                    }
                    let subject = registry.subjects.get_mut(slug).expect("known slug");
                    let list = if field == "part_of" {
                        &mut subject.part_of
                    } else {
                        &mut subject.depends_on
                    };
                    if !list.contains(target) {
                        list.push(target.clone());
                    }
                }
            }
        }
        let cyclic = part_of_cycle_members(&registry.subjects);
        for slug in &cyclic {
            registry.problem(format!("subject {slug:?} part_of forms a cycle"));
            if let Some(subject) = registry.subjects.get_mut(slug) {
                subject.part_of.clear();
            }
        }

        for subject in registry.subjects.values() {
            if !unresolvable_slugs.contains(&subject.slug) {
                registry
                    .lookup
                    .insert(subject.slug.clone(), subject.slug.clone());
            }
        }
        for (alias, slug) in alias_owner {
            registry.lookup.insert(alias, slug);
        }
        registry
    }

    /// The subject a `zbrain.about` value names, by slug or alias
    /// (case-insensitive, surrounding whitespace ignored).
    pub fn resolve(&self, value: &str) -> Option<&Subject> {
        self.lookup
            .get(&normalize(value))
            .and_then(|slug| self.subjects.get(slug))
    }

    fn problem(&mut self, text: String) {
        self.problems.push(format!("{SUBJECTS_PATH}: {text}"));
    }
}

/// Workspace-local ontology discovery profile, `ontology/profile.yaml`.
/// The file is optional. It scopes discovery/proposal rules; it is not a
/// trusted-knowledge input and never changes claim verification by itself.
pub const PROFILE_PATH: &str = "ontology/profile.yaml";
pub const PROFILE_VERSION: i64 = 1;

/// Workspace-local competency questions, `ontology/competency.yaml`.
pub const COMPETENCY_PATH: &str = "ontology/competency.yaml";
pub const COMPETENCY_VERSION: i64 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceProfile {
    /// Whether `ontology/profile.yaml` exists. A missing file uses all v1 kinds.
    pub present: bool,
    pub allowed_kinds: BTreeSet<String>,
    pub problems: Vec<String>,
}

impl Default for WorkspaceProfile {
    fn default() -> Self {
        Self {
            present: false,
            allowed_kinds: SUBJECT_KINDS.iter().map(|kind| kind.to_string()).collect(),
            problems: Vec::new(),
        }
    }
}

impl WorkspaceProfile {
    /// Loads the optional profile. Missing means the v1 default profile;
    /// malformed content is reported and restrictive input is not invented.
    pub fn load(paths: &Paths, workspace: &str) -> Result<WorkspaceProfile, ClaimError> {
        let path = resolve_workspace_path(paths, workspace, PROFILE_PATH).map_err(message)?;
        match read_bounded_file(&path, PROFILE_PATH)? {
            Some(bytes) => Ok(WorkspaceProfile::parse(&bytes)),
            None => Ok(WorkspaceProfile::default()),
        }
    }

    pub fn parse(bytes: &[u8]) -> WorkspaceProfile {
        let mut profile = WorkspaceProfile {
            present: true,
            ..WorkspaceProfile::default()
        };
        let document = match crate::yaml::de::document(bytes) {
            Ok(document) => document,
            Err(err) => {
                profile.allowed_kinds.clear();
                profile.problem(format!("cannot be parsed: {err}"));
                return profile;
            }
        };
        match document.get("version") {
            Some(Yaml::Integer(PROFILE_VERSION)) => {}
            other => {
                profile.allowed_kinds.clear();
                profile.problem(format!(
                    "version must be {PROFILE_VERSION}, got {}",
                    other.map(describe).unwrap_or_else(|| "nothing".into())
                ));
                return profile;
            }
        }
        let mut explicit_kinds: Option<BTreeSet<String>> = None;
        for (key, value) in document {
            match key.as_str() {
                "version" => {}
                "allowed_kinds" => match string_or_list(&value) {
                    Some(values) => {
                        let mut kinds = BTreeSet::new();
                        for kind in values {
                            if SUBJECT_KINDS.contains(&kind.as_str()) {
                                kinds.insert(kind);
                            } else {
                                profile.problem(format!(
                                    "allowed kind {kind:?} is not one of {}",
                                    SUBJECT_KINDS.join(", ")
                                ));
                            }
                        }
                        explicit_kinds = Some(kinds);
                    }
                    None => {
                        profile.problem(
                            "allowed_kinds must be a string or a list of strings".to_string(),
                        );
                        explicit_kinds = Some(BTreeSet::new());
                    }
                },
                other => profile.problem(format!("unknown top-level field {other:?}")),
            }
        }
        if let Some(kinds) = explicit_kinds {
            profile.allowed_kinds = kinds;
        }
        profile
    }

    pub fn allows_kind(&self, kind: &str) -> bool {
        self.allowed_kinds.contains(kind)
    }

    fn problem(&mut self, text: String) {
        self.problems.push(format!("{PROFILE_PATH}: {text}"));
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompetencyQuestion {
    pub id: String,
    pub question: String,
    pub expect_claim_ids: Vec<String>,
    pub expect_gap: bool,
    /// Optional RFC3339 historical scope passed through to trusted retrieval.
    pub as_of: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompetencyQuestions {
    pub present: bool,
    pub evaluation: Vec<CompetencyQuestion>,
    /// Free-form prompts used only as discovery input, never mixed into the
    /// evaluation set.
    pub discovery_inputs: Vec<String>,
    pub problems: Vec<String>,
}

impl CompetencyQuestions {
    pub fn load(paths: &Paths, workspace: &str) -> Result<CompetencyQuestions, ClaimError> {
        let path = resolve_workspace_path(paths, workspace, COMPETENCY_PATH).map_err(message)?;
        match read_bounded_file(&path, COMPETENCY_PATH)? {
            Some(bytes) => Ok(CompetencyQuestions::parse(&bytes)),
            None => Ok(CompetencyQuestions::default()),
        }
    }

    pub fn parse(bytes: &[u8]) -> CompetencyQuestions {
        let mut competency = CompetencyQuestions {
            present: true,
            ..CompetencyQuestions::default()
        };
        let document = match crate::yaml::de::document(bytes) {
            Ok(document) => document,
            Err(err) => {
                competency.problem(format!("cannot be parsed: {err}"));
                return competency;
            }
        };
        match document.get("version") {
            Some(Yaml::Integer(COMPETENCY_VERSION)) => {}
            other => {
                competency.problem(format!(
                    "version must be {COMPETENCY_VERSION}, got {}",
                    other.map(describe).unwrap_or_else(|| "nothing".into())
                ));
                return competency;
            }
        }
        for (key, value) in document {
            match key.as_str() {
                "version" => {}
                "evaluation" => parse_evaluation_entries(&value, &mut competency),
                "discovery_inputs" => match string_or_list(&value) {
                    Some(values) => competency.discovery_inputs = values,
                    None => competency.problem(
                        "discovery_inputs must be a string or a list of strings".to_string(),
                    ),
                },
                other => competency.problem(format!("unknown top-level field {other:?}")),
            }
        }
        competency
    }

    fn problem(&mut self, text: String) {
        self.problems.push(format!("{COMPETENCY_PATH}: {text}"));
    }
}

fn parse_evaluation_entries(value: &Yaml, competency: &mut CompetencyQuestions) {
    let entries = match value {
        Yaml::Array(entries) => entries,
        other => {
            competency.problem(format!(
                "evaluation must be a sequence, got {}",
                describe(other)
            ));
            return;
        }
    };
    let mut seen = BTreeSet::new();
    for entry in entries {
        let Yaml::Hash(fields) = entry else {
            competency.problem(format!(
                "evaluation entry must be a mapping, got {}",
                describe(entry)
            ));
            continue;
        };
        let mut strings = BTreeMap::new();
        let mut expect_gap = false;
        let mut expect_claim_ids = Vec::new();
        let mut valid_shape = true;
        for (key, value) in fields {
            let Yaml::String(name) = key else {
                competency.problem(format!(
                    "evaluation entry field {} must be a string",
                    describe(key)
                ));
                valid_shape = false;
                continue;
            };
            match name.as_str() {
                "id" | "question" | "as_of" => match value {
                    Yaml::String(text) => {
                        strings.insert(name.clone(), text.clone());
                    }
                    other => {
                        competency.problem(format!(
                            "evaluation entry {name} must be a string, got {}",
                            describe(other)
                        ));
                        valid_shape = false;
                    }
                },
                "expect_claims" => match string_or_list(value) {
                    Some(values) => expect_claim_ids = values,
                    None => {
                        competency.problem(
                            "evaluation entry expect_claims must be a string or list of strings"
                                .to_string(),
                        );
                        valid_shape = false;
                    }
                },
                "expect_gap" => match value {
                    Yaml::Boolean(flag) => expect_gap = *flag,
                    other => {
                        competency.problem(format!(
                            "evaluation entry expect_gap must be a boolean, got {}",
                            describe(other)
                        ));
                        valid_shape = false;
                    }
                },
                other => {
                    competency.problem(format!("evaluation entry has unknown field {other:?}"));
                    valid_shape = false;
                }
            }
        }
        if !valid_shape {
            continue;
        }
        let id = strings.get("id").cloned().unwrap_or_default();
        let question = strings.get("question").cloned().unwrap_or_default();
        let as_of = strings.get("as_of").cloned().unwrap_or_default();
        if !is_subject_slug(&id) {
            competency.problem(format!(
                "evaluation id {id:?} must be lowercase letters, digits and single hyphens"
            ));
            continue;
        }
        if !seen.insert(id.clone()) {
            competency.problem(format!("evaluation id {id:?} is duplicated"));
            continue;
        }
        if question.trim().is_empty() {
            competency.problem(format!("evaluation {id:?} question must not be empty"));
            continue;
        }
        let mut malformed_id = false;
        for claim_id in &expect_claim_ids {
            if !crate::claims::is_claim_id(claim_id) {
                competency.problem(format!(
                    "evaluation {id:?} expected claim id {claim_id:?} must match clm_<32 lowercase hex chars>"
                ));
                malformed_id = true;
            }
        }
        if malformed_id {
            continue;
        }
        if expect_gap && !expect_claim_ids.is_empty() {
            competency.problem(format!(
                "evaluation {id:?} cannot expect both a gap and claim ids"
            ));
            continue;
        }
        if !expect_gap && expect_claim_ids.is_empty() {
            competency.problem(format!(
                "evaluation {id:?} must expect claim ids or set expect_gap: true"
            ));
            continue;
        }
        if !as_of.is_empty() && !is_competency_timestamp(&as_of) {
            competency.problem(format!(
                "evaluation {id:?} as_of must be an RFC3339 timestamp"
            ));
            continue;
        }
        competency.evaluation.push(CompetencyQuestion {
            id,
            question,
            expect_claim_ids,
            expect_gap,
            as_of,
        });
    }
}

/// Competency timestamps must be both valid RFC3339 and accepted by the
/// trusted query temporal parser. Chrono validates calendar and offset ranges;
/// the uppercase check and query parse reject lowercase `t`/`z`, empty
/// fractions and leap seconds that retrieval itself cannot evaluate.
fn is_competency_timestamp(value: &str) -> bool {
    value.as_bytes().get(10) == Some(&b'T')
        && !value.bytes().any(|byte| byte == b't' || byte == b'z')
        && chrono::DateTime::parse_from_rfc3339(value).is_ok()
        && crate::query::parse_rfc3339_go(value).is_ok()
}

fn read_bounded_file(
    path: &std::path::Path,
    relative: &str,
) -> Result<Option<Vec<u8>>, ClaimError> {
    let info = match std::fs::symlink_metadata(path) {
        Ok(info) => info,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(ClaimError::Io(err)),
    };
    if !info.file_type().is_file() {
        return Err(message(format!("{relative} must be a regular file")));
    }
    if info.len() > MAX_REGISTRY_BYTES {
        return Err(message(format!(
            "{relative} exceeds {MAX_REGISTRY_BYTES} bytes"
        )));
    }
    Ok(Some(std::fs::read(path)?))
}

pub fn is_subject_slug(value: &str) -> bool {
    !value.is_empty()
        && value.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

pub(crate) fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}

fn string_or_list(value: &Yaml) -> Option<Vec<String>> {
    match value {
        Yaml::String(single) => Some(vec![single.clone()]),
        Yaml::Array(items) => items
            .iter()
            .map(|item| match item {
                Yaml::String(value) => Some(value.clone()),
                _ => None,
            })
            .collect(),
        Yaml::Null => Some(Vec::new()),
        _ => None,
    }
}

fn describe(value: &Yaml) -> String {
    match value {
        Yaml::String(value) => format!("{value:?}"),
        Yaml::Integer(value) => value.to_string(),
        Yaml::Real(value) => value.clone(),
        Yaml::Boolean(value) => value.to_string(),
        Yaml::Array(_) => "a sequence".into(),
        Yaml::Hash(_) => "a mapping".into(),
        Yaml::Null => "null".into(),
        Yaml::Alias(_) | Yaml::BadValue => "an invalid value".into(),
    }
}

/// Slugs on a `part_of` cycle, sorted.
pub(crate) fn part_of_cycle_members(subjects: &BTreeMap<String, Subject>) -> BTreeSet<String> {
    let mut members = BTreeSet::new();
    for start in subjects.keys() {
        // Walk every part_of path from `start`; reaching `start` again
        // puts it on a cycle. The graph is small, so a plain DFS will do.
        let mut stack: Vec<&str> = subjects[start].part_of.iter().map(String::as_str).collect();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        while let Some(next) = stack.pop() {
            if next == start {
                members.insert(start.clone());
                break;
            }
            if !seen.insert(next) {
                continue;
            }
            if let Some(subject) = subjects.get(next) {
                stack.extend(subject.part_of.iter().map(String::as_str));
            }
        }
    }
    members
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "version: 1
subjects:
  platform: {kind: system}
  deploy-pipeline: {kind: system, aliases: [Deploy, deployment], part_of: platform}
  release-policy:
    kind: concept
    depends_on: [deploy-pipeline]
";

    #[test]
    fn parses_subjects_aliases_and_links() {
        let registry = Registry::parse(SAMPLE.as_bytes());
        assert!(registry.problems.is_empty(), "{:?}", registry.problems);
        let deploy = &registry.subjects["deploy-pipeline"];
        assert_eq!(deploy.kind, "system");
        assert_eq!(deploy.aliases, vec!["deploy", "deployment"]);
        assert_eq!(deploy.part_of, vec!["platform"]);
        assert_eq!(
            registry.subjects["release-policy"].depends_on,
            vec!["deploy-pipeline"]
        );
    }

    #[test]
    fn alias_resolves_to_subject() {
        let registry = Registry::parse(SAMPLE.as_bytes());
        for value in ["deploy-pipeline", "deploy", " Deployment "] {
            assert_eq!(
                registry.resolve(value).map(|s| s.slug.as_str()),
                Some("deploy-pipeline"),
                "{value}"
            );
        }
        assert!(registry.resolve("pipeline").is_none());
        assert!(registry.resolve("").is_none());
    }

    #[test]
    fn problems_are_reported_and_skipped() {
        let registry = Registry::parse(
            b"version: 1
subjects:
  Bad_Slug: {kind: system}
  alpha: {kind: widget, aliases: [beta, shared], part_of: gamma}
  beta: {aliases: [shared], part_of: alpha, colour: red}
  gamma: {part_of: beta}
",
        );
        let problems = registry.problems.join("\n");
        for want in [
            "\"Bad_Slug\" must be lowercase",
            "kind \"widget\" is not one of",
            "alias \"beta\" of alpha collides with subject \"beta\"",
            "alias \"shared\" collides across subjects alpha, beta; dropped from all of them",
            "unknown field \"colour\"",
            "\"alpha\" part_of forms a cycle",
        ] {
            assert!(problems.contains(want), "missing {want:?} in\n{problems}");
        }
        assert!(!registry.subjects.contains_key("Bad_Slug"));
        assert!(registry.resolve("shared").is_none());
        assert!(registry.resolve("beta").is_none());
        assert!(registry.subjects["alpha"].aliases.is_empty());
        assert!(registry.subjects["beta"].aliases.is_empty());
        assert!(registry.subjects.values().all(|s| s.part_of.is_empty()));
    }

    #[test]
    fn unreadable_or_wrong_version_is_empty_with_a_problem() {
        for bytes in [
            &b"version: 2\nsubjects: {}\n"[..],
            b"- not a mapping\n",
            b"version: [1\n",
        ] {
            let registry = Registry::parse(bytes);
            assert!(registry.subjects.is_empty());
            assert_eq!(registry.problems.len(), 1, "{:?}", registry.problems);
        }
    }

    #[test]
    fn profile_defaults_to_all_v1_kinds_and_scopes_explicit_kinds() {
        let missing = WorkspaceProfile::default();
        assert!(!missing.present);
        for kind in SUBJECT_KINDS {
            assert!(missing.allows_kind(kind));
        }

        let scoped = WorkspaceProfile::parse(b"version: 1\nallowed_kinds: [system, concept]\n");
        assert!(scoped.problems.is_empty(), "{:?}", scoped.problems);
        assert!(scoped.present);
        assert!(scoped.allows_kind("system"));
        assert!(scoped.allows_kind("concept"));
        assert!(!scoped.allows_kind("tool"));
    }

    #[test]
    fn profile_rejects_invented_kinds_without_inventing_defaults() {
        let malformed = WorkspaceProfile::parse(b"version: 1\nallowed_kinds: [system, widget]\n");
        assert!(malformed.allows_kind("system"));
        assert!(!malformed.allows_kind("widget"));
        assert!(malformed.problems.iter().any(|p| p.contains("widget")));

        let wrong_version = WorkspaceProfile::parse(b"version: 2\nallowed_kinds: [system]\n");
        assert!(!wrong_version.allows_kind("system"));
        assert_eq!(wrong_version.problems.len(), 1);
    }

    #[test]
    fn competency_questions_keep_evaluation_separate_from_discovery() {
        let parsed = CompetencyQuestions::parse(
            b"version: 1\nevaluation:\n  - id: historical-deploy\n    question: What was the deployment gate?\n    expect_claims: [clm_0123456789abcdef0123456789abcdef]\n    as_of: 2026-01-01T00:00:00Z\n  - id: current-unknown\n    question: What is the current owner?\n    expect_gap: true\ndiscovery_inputs:\n  - Find subsystem names in approved claims.\n",
        );
        assert!(parsed.problems.is_empty(), "{:?}", parsed.problems);
        assert_eq!(parsed.evaluation.len(), 2);
        assert_eq!(parsed.evaluation[0].as_of, "2026-01-01T00:00:00Z");
        assert_eq!(
            parsed.evaluation[0].expect_claim_ids,
            vec!["clm_0123456789abcdef0123456789abcdef"]
        );
        assert!(parsed.evaluation[1].expect_gap);
        assert_eq!(parsed.discovery_inputs.len(), 1);
    }

    #[test]
    fn competency_questions_reject_foreign_shape_and_bad_ids() {
        let parsed = CompetencyQuestions::parse(
            b"version: 1\nevaluation:\n  - id: bad\n    question: unsupported\n    expect_claims: [evd_0123456789abcdef0123456789abcdef]\n  - id: bad\n    question: duplicate\n    expect_gap: true\n  - id: mixed\n    question: mixed\n    expect_gap: true\n    expect_claims: [clm_0123456789abcdef0123456789abcdef]\n",
        );
        assert!(parsed.evaluation.is_empty());
        let problems = parsed.problems.join("\n");
        assert!(
            problems.contains("must match clm_<32 lowercase hex chars>"),
            "{problems}"
        );
        assert!(
            problems.contains("cannot expect both a gap and claim ids"),
            "{problems}"
        );
    }
}
