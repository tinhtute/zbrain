//! The "Where to start" map (plan R10): a short Markdown digest of the slim
//! graph (subjects, aliases, approved-claim counts) that `reindex` writes
//! next to the index database as `indexes/<workspace>.map.md`. It is a
//! derived, disposable navigation aid for the owner: `ask`, `memory_ask` and
//! the MCP gateway never read or return it, and it never lives under `wiki/`.

use std::collections::BTreeMap;

use crate::index::graph::{Graph, EDGE_ABOUT, NODE_CLAIM};
use crate::ontology::{Registry, SUBJECTS_PATH};

/// Hard cap on map lines, header included.
pub const MAP_MAX_LINES: usize = 40;

/// Renders the map. Output is deterministic: subjects sort by approved-claim
/// count (most first), then slug. When subjects do not fit, the last line
/// says how many were left out.
pub fn render(workspace: &str, graph: &Graph, registry: &Registry) -> String {
    let mut counts: BTreeMap<&str, usize> =
        graph.subjects().map(|node| (node.id.as_str(), 0)).collect();
    let mut filed: BTreeMap<&str, ()> = BTreeMap::new();
    for edge in graph.edges.iter().filter(|edge| edge.kind == EDGE_ABOUT) {
        if let Some(count) = counts.get_mut(edge.target.as_str()) {
            *count += 1;
            filed.insert(edge.source.as_str(), ());
        }
    }
    let unfiled = graph
        .nodes
        .iter()
        .filter(|node| node.kind == NODE_CLAIM && !filed.contains_key(node.id.as_str()))
        .count();

    let mut subjects: Vec<(&str, usize)> = counts.into_iter().collect();
    subjects.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(right.0)));

    let mut entries: Vec<String> = subjects
        .iter()
        .map(|(slug, count)| {
            let mut line = format!("- {slug}");
            if let Some(subject) = registry.subjects.get(*slug) {
                line.push_str(&format!(" ({})", subject.kind));
            }
            line.push_str(&format!(": {}", claims_label(*count)));
            if let Some(subject) = registry.subjects.get(*slug) {
                if !subject.aliases.is_empty() {
                    line.push_str(&format!("; aliases: {}", subject.aliases.join(", ")));
                }
            }
            line
        })
        .collect();
    if subjects.is_empty() {
        entries.push(format!(
            "- No subjects yet; define them in {SUBJECTS_PATH}."
        ));
    }
    let unfiled_line = (unfiled > 0).then(|| format!("- (no subject): {}", claims_label(unfiled)));

    let mut lines = vec![
        format!("# Where to start: {workspace}"),
        String::new(),
        "Derived by `zbrain reindex` from approved claims; navigation only, not trusted memory."
            .to_string(),
        String::new(),
        "## Subjects".to_string(),
        String::new(),
    ];
    let budget = MAP_MAX_LINES - lines.len() - usize::from(unfiled_line.is_some());
    if entries.len() > budget {
        let shown = budget - 1;
        let hidden = entries.len() - shown;
        entries.truncate(shown);
        entries.push(format!("- {hidden} more subjects in {SUBJECTS_PATH}"));
    }
    lines.extend(entries);
    lines.extend(unfiled_line);
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn claims_label(count: usize) -> String {
    if count == 1 {
        "1 claim".to_string()
    } else {
        format!("{count} claims")
    }
}

// Tests.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_empty_registry_points_at_subjects_file() {
        let text = render("research", &Graph::default(), &Registry::default());
        assert!(text.contains("- No subjects yet; define them in ontology/subjects.yaml."));
        assert!(text.lines().count() <= MAP_MAX_LINES);
    }

    #[test]
    fn render_caps_lines_with_unfiled_claims() {
        let mut yaml = String::from("version: 1\nsubjects:\n");
        for index in 0..60 {
            yaml.push_str(&format!("  s-{index:02}:\n    kind: tool\n"));
        }
        let registry = Registry::parse(yaml.as_bytes());
        let claim = crate::claims::Claim {
            id: "clm_x".to_string(),
            status: crate::claims::CLAIM_STATUS_APPROVED.to_string(),
            ..Default::default()
        };
        let graph = Graph::build(&[claim], &registry);
        let text = render("research", &graph, &registry);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), MAP_MAX_LINES);
        assert_eq!(
            lines[MAP_MAX_LINES - 2],
            "- 28 more subjects in ontology/subjects.yaml"
        );
        assert_eq!(lines[MAP_MAX_LINES - 1], "- (no subject): 1 claim");
    }
}
