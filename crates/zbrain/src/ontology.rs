//! ontology.rs — the workspace subject registry, `ontology/subjects.yaml`
//! (slim graph phase 1). Subjects are the hubs that claims point at through
//! `zbrain.about`; an alias resolves to its subject. The registry lives
//! outside `wiki/` and is advisory in phase 1: a malformed entry is reported
//! in [`Registry::problems`] and skipped, never failing a rebuild.

use std::collections::{BTreeMap, BTreeSet};

use yaml_rust2::Yaml;

use crate::boundary::resolve_workspace_path;
use crate::claims::{message, ClaimError};
use crate::paths::Paths;

/// Workspace-relative registry path.
pub const SUBJECTS_PATH: &str = "ontology/subjects.yaml";
pub const REGISTRY_VERSION: i64 = 1;
pub const SUBJECT_KINDS: [&str; 6] = ["system", "component", "concept", "tool", "team", "project"];
const MAX_REGISTRY_BYTES: u64 = 1 << 20;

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

pub fn is_subject_slug(value: &str) -> bool {
    !value.is_empty()
        && value.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn normalize(value: &str) -> String {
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
fn part_of_cycle_members(subjects: &BTreeMap<String, Subject>) -> BTreeSet<String> {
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
}
