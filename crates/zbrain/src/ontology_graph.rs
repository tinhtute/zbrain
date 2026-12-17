//! Bounded traversal over the derived ontology graph. The graph is advisory
//! navigation metadata; callers must revalidate every candidate claim through
//! the trusted retrieval path before serving it.

use std::collections::{BTreeMap, BTreeSet};

use crate::index::graph::{Graph, EDGE_ABOUT, EDGE_DEPENDS_ON, EDGE_PART_OF, NODE_SUBJECT};
use crate::ontology::Registry;

pub const DEFAULT_MAX_DEPTH: usize = 2;
pub const DEFAULT_MAX_FANOUT: usize = 16;
pub const MAX_TRAVERSAL_DEPTH: usize = 8;
pub const MAX_TRAVERSAL_FANOUT: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraversalOptions {
    max_depth: usize,
    max_fanout: usize,
}

impl Default for TraversalOptions {
    fn default() -> Self {
        Self {
            max_depth: DEFAULT_MAX_DEPTH,
            max_fanout: DEFAULT_MAX_FANOUT,
        }
    }
}

impl TraversalOptions {
    pub fn bounded(max_depth: usize, max_fanout: usize) -> Self {
        Self {
            max_depth: max_depth.clamp(1, MAX_TRAVERSAL_DEPTH),
            max_fanout: max_fanout.clamp(1, MAX_TRAVERSAL_FANOUT),
        }
    }

    pub fn max_depth(self) -> usize {
        self.max_depth
    }

    pub fn max_fanout(self) -> usize {
        self.max_fanout
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraversedSubject {
    pub slug: String,
    pub depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraversedEdge {
    pub source: String,
    pub target: String,
    pub kind: String,
    /// Direction relative to the subject whose expansion considered this edge.
    pub direction: String,
    pub depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimCandidate {
    pub claim_id: String,
    pub subject: String,
    pub depth: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubjectTraversal {
    pub subjects: Vec<TraversedSubject>,
    pub edges: Vec<TraversedEdge>,
    pub claim_candidates: Vec<ClaimCandidate>,
}

/// Traverses subject-to-subject `part_of`/`depends_on` edges in either
/// direction. Expansion is breadth-first, globally visited, depth-limited and
/// per-subject fan-out-limited; every ordering decision is deterministic.
pub fn traverse_subject_graph(
    graph: &Graph,
    seeds: &[String],
    options: TraversalOptions,
) -> SubjectTraversal {
    let subject_ids: BTreeSet<&str> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == NODE_SUBJECT)
        .map(|node| node.id.as_str())
        .collect();
    let mut depths: BTreeMap<String, usize> = BTreeMap::new();
    for seed in seeds {
        if subject_ids.contains(seed.as_str()) {
            depths.entry(seed.clone()).or_insert(0);
        }
    }
    let max_depth = options.max_depth.min(MAX_TRAVERSAL_DEPTH);
    let max_fanout = options.max_fanout.min(MAX_TRAVERSAL_FANOUT);
    let mut edges = Vec::new();
    let mut emitted_edges = BTreeSet::new();
    let mut frontier: Vec<String> = depths.keys().cloned().collect();
    for depth in 0..max_depth {
        if frontier.is_empty() {
            break;
        }
        let mut next = Vec::new();
        for subject in &frontier {
            let mut neighbors: Vec<(&str, &str, &str, &str)> = Vec::new();
            for edge in &graph.edges {
                if edge.kind != EDGE_PART_OF && edge.kind != EDGE_DEPENDS_ON {
                    continue;
                }
                if edge.source == *subject {
                    neighbors.push((
                        edge.target.as_str(),
                        edge.kind.as_str(),
                        edge.source.as_str(),
                        "outgoing",
                    ));
                } else if edge.target == *subject {
                    neighbors.push((
                        edge.source.as_str(),
                        edge.kind.as_str(),
                        edge.target.as_str(),
                        "incoming",
                    ));
                }
            }
            neighbors.sort();
            neighbors.dedup();
            for (other, kind, endpoint, direction) in neighbors.into_iter().take(max_fanout) {
                let source = if direction == "outgoing" {
                    subject.clone()
                } else {
                    other.to_string()
                };
                let target = if direction == "outgoing" {
                    other.to_string()
                } else {
                    endpoint.to_string()
                };
                if emitted_edges.insert((source.clone(), target.clone(), kind.to_string())) {
                    edges.push(TraversedEdge {
                        source,
                        target,
                        kind: kind.to_string(),
                        direction: direction.to_string(),
                        depth: depth + 1,
                    });
                }
                if !depths.contains_key(other) {
                    depths.insert(other.to_string(), depth + 1);
                    next.push(other.to_string());
                }
            }
        }
        next.sort();
        next.dedup();
        frontier = next;
    }

    let mut subjects: Vec<TraversedSubject> = depths
        .iter()
        .map(|(slug, depth)| TraversedSubject {
            slug: slug.clone(),
            depth: *depth,
        })
        .collect();
    subjects.sort_by(|left, right| {
        left.depth
            .cmp(&right.depth)
            .then_with(|| left.slug.cmp(&right.slug))
    });
    let mut candidates: BTreeMap<String, ClaimCandidate> = BTreeMap::new();
    for edge in &graph.edges {
        if edge.kind != EDGE_ABOUT {
            continue;
        }
        let Some(depth) = depths.get(&edge.target).copied() else {
            continue;
        };
        let candidate = ClaimCandidate {
            claim_id: edge.source.clone(),
            subject: edge.target.clone(),
            depth,
        };
        candidates
            .entry(edge.source.clone())
            .and_modify(|existing| {
                if candidate.depth < existing.depth
                    || (candidate.depth == existing.depth && candidate.subject < existing.subject)
                {
                    *existing = candidate.clone();
                }
            })
            .or_insert(candidate);
    }
    let mut claim_candidates: Vec<ClaimCandidate> = candidates.into_values().collect();
    claim_candidates.sort_by(|left, right| {
        left.depth
            .cmp(&right.depth)
            .then_with(|| left.claim_id.cmp(&right.claim_id))
            .then_with(|| left.subject.cmp(&right.subject))
    });
    SubjectTraversal {
        subjects,
        edges,
        claim_candidates,
    }
}

/// Returns registry subjects whose slug or alias appears as a normalized word
/// sequence in the query. This is deterministic lexical matching only; it is
/// not semantic inference and never involves a model.
pub fn subject_seeds_for_query(registry: &Registry, query: &str) -> Vec<String> {
    if let Some(subject) = registry.resolve(query) {
        return vec![subject.slug.clone()];
    }
    let query_words = normalized_words(query);
    registry
        .subjects
        .values()
        .filter(|subject| {
            // Collision decisions are authoritative: a slug dropped by the
            // registry cannot become a seed again through loose word matching.
            if registry.resolve(&subject.slug).is_none() {
                return false;
            }
            contains_exact_name(query, &subject.slug)
                || contains_word_sequence(&query_words, &normalized_words(&subject.slug))
                || subject.aliases.iter().any(|alias| {
                    if contains_exact_name(query, alias) {
                        return true;
                    }
                    // Punctuation is significant in aliases such as C++, C#
                    // and ++. The word fallback deliberately ignores those
                    // aliases unless their exact spelling occurred above;
                    // otherwise distinct language names collapse to the same
                    // normalized token.
                    !requires_exact_match(alias)
                        && contains_word_sequence(&query_words, &normalized_words(alias))
                })
        })
        .map(|subject| subject.slug.clone())
        .collect()
}

fn requires_exact_match(name: &str) -> bool {
    name.chars()
        .any(|ch| !ch.is_alphanumeric() && !ch.is_whitespace())
}

fn contains_exact_name(query: &str, name: &str) -> bool {
    let needle = name.trim().to_lowercase();
    if needle.is_empty() {
        return false;
    }
    let haystack = query.to_lowercase();
    haystack.match_indices(&needle).any(|(index, _)| {
        let before = haystack[..index].chars().next_back();
        let after = haystack[index + needle.len()..].chars().next();
        opening_boundary(before) && closing_boundary(after)
    })
}

fn opening_boundary(ch: Option<char>) -> bool {
    match ch {
        None => true,
        Some(ch) => ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | ',' | ';' | ':'),
    }
}

fn closing_boundary(ch: Option<char>) -> bool {
    match ch {
        None => true,
        Some(ch) => {
            ch.is_whitespace() || matches!(ch, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}')
        }
    }
}

/// Subjects directly linked from claim ids through advisory `about` edges.
pub fn subjects_for_claims(graph: &Graph, claim_ids: &[String]) -> Vec<String> {
    let ids: BTreeSet<&str> = claim_ids.iter().map(String::as_str).collect();
    let mut subjects: Vec<String> = graph
        .edges
        .iter()
        .filter(|edge| edge.kind == EDGE_ABOUT && ids.contains(edge.source.as_str()))
        .map(|edge| edge.target.clone())
        .collect();
    subjects.sort();
    subjects.dedup();
    subjects
}

fn normalized_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in text.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn contains_word_sequence(haystack: &[String], needle: &[String]) -> bool {
    !needle.is_empty()
        && needle.len() <= haystack.len()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::graph::{Edge, Node, NODE_CLAIM};

    fn node(id: &str, kind: &str) -> Node {
        Node {
            id: id.into(),
            kind: kind.into(),
            label: id.into(),
            detail: String::new(),
        }
    }

    fn edge(source: &str, target: &str, kind: &str) -> Edge {
        Edge {
            source: source.into(),
            target: target.into(),
            kind: kind.into(),
        }
    }

    #[test]
    fn traversal_is_bounded_deterministic_and_cycle_safe() {
        let graph = Graph {
            nodes: vec![
                node("a", NODE_SUBJECT),
                node("b", NODE_SUBJECT),
                node("c", NODE_SUBJECT),
                node("d", NODE_SUBJECT),
                node("clm_b", NODE_CLAIM),
                node("clm_c", NODE_CLAIM),
            ],
            edges: vec![
                edge("a", "b", EDGE_PART_OF),
                edge("b", "a", EDGE_DEPENDS_ON),
                edge("b", "c", EDGE_PART_OF),
                edge("c", "d", EDGE_PART_OF),
                edge("clm_b", "b", EDGE_ABOUT),
                edge("clm_c", "c", EDGE_ABOUT),
            ],
        };
        let traversal =
            traverse_subject_graph(&graph, &["a".to_string()], TraversalOptions::bounded(2, 4));
        let subjects: Vec<(&str, usize)> = traversal
            .subjects
            .iter()
            .map(|subject| (subject.slug.as_str(), subject.depth))
            .collect();
        assert_eq!(subjects, [("a", 0), ("b", 1), ("c", 2)]);
        let claims: Vec<&str> = traversal
            .claim_candidates
            .iter()
            .map(|candidate| candidate.claim_id.as_str())
            .collect();
        assert_eq!(claims, ["clm_b", "clm_c"]);
    }

    #[test]
    fn traversal_emits_each_directed_edge_once() {
        let graph = Graph {
            nodes: vec![node("a", NODE_SUBJECT), node("b", NODE_SUBJECT)],
            edges: vec![edge("a", "b", EDGE_PART_OF)],
        };
        let traversal = traverse_subject_graph(
            &graph,
            &["a".to_string(), "b".to_string()],
            TraversalOptions::bounded(2, 4),
        );
        let edges: Vec<(&str, &str, &str)> = traversal
            .edges
            .iter()
            .map(|edge| {
                (
                    edge.source.as_str(),
                    edge.target.as_str(),
                    edge.kind.as_str(),
                )
            })
            .collect();
        assert_eq!(edges, [("a", "b", EDGE_PART_OF)]);
    }

    #[test]
    fn fanout_limit_is_per_subject_and_deterministic() {
        let graph = Graph {
            nodes: vec![
                node("a", NODE_SUBJECT),
                node("b", NODE_SUBJECT),
                node("c", NODE_SUBJECT),
                node("d", NODE_SUBJECT),
            ],
            edges: vec![
                edge("a", "d", EDGE_PART_OF),
                edge("a", "b", EDGE_PART_OF),
                edge("a", "c", EDGE_PART_OF),
            ],
        };
        let traversal =
            traverse_subject_graph(&graph, &["a".to_string()], TraversalOptions::bounded(2, 2));
        let subjects: Vec<&str> = traversal
            .subjects
            .iter()
            .map(|subject| subject.slug.as_str())
            .collect();
        assert_eq!(subjects, ["a", "b", "c"]);
    }

    #[test]
    fn query_seed_matching_uses_normalized_words() {
        let registry = Registry::parse(
            br#"version: 1
subjects:
  tide-gauge:
    kind: system
    aliases: ["water level"]
  kiln:
    kind: concept
"#,
        );
        assert_eq!(
            subject_seeds_for_query(&registry, "How does the tide gauge work?"),
            vec!["tide-gauge"]
        );
        assert_eq!(
            subject_seeds_for_query(&registry, "water level in March"),
            vec!["tide-gauge"]
        );
        assert!(subject_seeds_for_query(&registry, "tidewater gauge").is_empty());
    }
}
