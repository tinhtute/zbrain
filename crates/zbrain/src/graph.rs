//! Slim graph (plan R9): subject and claim nodes with typed edges, derived
//! at reindex time from the verified scan only. A claim becomes a node only
//! when it is approved with a valid digest, signature and support closure
//! (the same set that can enter trusted results); drafts and evidence never
//! become nodes. The graph is navigation metadata: it lives in the disposable
//! index and never feeds trusted answers.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;

use crate::claims::{Claim, CLAIM_STATUS_APPROVED};
use crate::ontology::Registry;

pub const NODE_SUBJECT: &str = "subject";
pub const NODE_CLAIM: &str = "claim";

pub const EDGE_ABOUT: &str = "about";
pub const EDGE_SUPPORTS: &str = "supports";
pub const EDGE_SUPERSEDES: &str = "supersedes";
pub const EDGE_CONFLICTS_WITH: &str = "conflicts_with";
pub const EDGE_CONTRADICTS: &str = "contradicts";
pub const EDGE_PART_OF: &str = "part_of";
pub const EDGE_DEPENDS_ON: &str = "depends_on";

/// A node: a registry subject (id = slug, detail = subject kind) or an
/// approved claim (id = claim id, detail = tier). Claim ids start with
/// `clm_` and slugs never contain `_`, so the id spaces cannot collide.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Node {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Edge {
    pub source: String,
    pub target: String,
    pub kind: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Graph {
    /// Sorted by id.
    pub nodes: Vec<Node>,
    /// Sorted by (source, target, kind); both endpoints are always nodes.
    pub edges: Vec<Edge>,
}

impl Graph {
    /// Builds the graph from validated claims. Non-approved claims are
    /// ignored, about values that resolve to no subject add no edge, and an
    /// edge whose endpoint is not a node is dropped.
    pub fn build(claims: &[Claim], registry: &Registry) -> Graph {
        let mut nodes: BTreeMap<String, Node> = BTreeMap::new();
        for subject in registry.subjects.values() {
            nodes.insert(
                subject.slug.clone(),
                Node {
                    id: subject.slug.clone(),
                    kind: NODE_SUBJECT.to_string(),
                    label: subject.slug.clone(),
                    detail: subject.kind.clone(),
                },
            );
        }
        let approved: Vec<&Claim> = claims
            .iter()
            .filter(|claim| claim.status == CLAIM_STATUS_APPROVED)
            .collect();
        for claim in &approved {
            nodes.insert(
                claim.id.clone(),
                Node {
                    id: claim.id.clone(),
                    kind: NODE_CLAIM.to_string(),
                    label: claim.title.clone(),
                    detail: claim.tier.clone(),
                },
            );
        }

        let mut edges: BTreeSet<Edge> = BTreeSet::new();
        let mut add = |source: &str, target: &str, kind: &str| {
            if source != target && nodes.contains_key(source) && nodes.contains_key(target) {
                edges.insert(Edge {
                    source: source.to_string(),
                    target: target.to_string(),
                    kind: kind.to_string(),
                });
            }
        };
        for subject in registry.subjects.values() {
            for target in &subject.part_of {
                add(&subject.slug, target, EDGE_PART_OF);
            }
            for target in &subject.depends_on {
                add(&subject.slug, target, EDGE_DEPENDS_ON);
            }
        }
        for claim in &approved {
            for value in &claim.about {
                if let Some(subject) = registry.resolve(value) {
                    add(&claim.id, &subject.slug, EDGE_ABOUT);
                }
            }
            for supporting in &claim.supporting_claim_ids {
                add(supporting, &claim.id, EDGE_SUPPORTS);
            }
            for old in &claim.supersedes {
                add(&claim.id, old, EDGE_SUPERSEDES);
            }
            for other in &claim.conflicts_with {
                add(&claim.id, other, EDGE_CONFLICTS_WITH);
            }
            for contradiction in &claim.contradicts {
                add(&claim.id, &contradiction.claim_id, EDGE_CONTRADICTS);
            }
        }
        Graph {
            nodes: nodes.into_values().collect(),
            edges: edges.into_iter().collect(),
        }
    }

    pub(crate) fn write(&self, conn: &Connection) -> rusqlite::Result<()> {
        let mut node =
            conn.prepare("insert into graph_nodes(id, kind, label, detail) values (?, ?, ?, ?)")?;
        for item in &self.nodes {
            node.execute(rusqlite::params![
                item.id,
                item.kind,
                item.label,
                item.detail
            ])?;
        }
        let mut edge =
            conn.prepare("insert into graph_edges(source, target, kind) values (?, ?, ?)")?;
        for item in &self.edges {
            edge.execute(rusqlite::params![item.source, item.target, item.kind])?;
        }
        Ok(())
    }

    /// Reads the graph tables of a published index database.
    pub fn read(conn: &Connection) -> rusqlite::Result<Graph> {
        let mut statement =
            conn.prepare("select id, kind, label, detail from graph_nodes order by id")?;
        let nodes = statement
            .query_map([], |row| {
                Ok(Node {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    label: row.get(2)?,
                    detail: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut statement = conn.prepare(
            "select source, target, kind from graph_edges order by source, target, kind",
        )?;
        let edges = statement
            .query_map([], |row| {
                Ok(Edge {
                    source: row.get(0)?,
                    target: row.get(1)?,
                    kind: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Graph { nodes, edges })
    }

    pub fn subjects(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter(|node| node.kind == NODE_SUBJECT)
    }

    pub fn has_node(&self, id: &str) -> bool {
        self.nodes
            .binary_search_by(|node| node.id.as_str().cmp(id))
            .is_ok()
    }
}

/// Schema for the graph tables, created alongside the claim tables.
pub(crate) const GRAPH_SCHEMA: &str = r#"
create table graph_nodes (
  id text not null primary key,
  kind text not null,
  label text not null,
  detail text not null
);
create table graph_edges (
  source text not null,
  target text not null,
  kind text not null,
  primary key (source, target, kind)
);
"#;

// Tests.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claims::CLAIM_STATUS_DRAFT;

    fn claim(id: &str, status: &str, about: &[&str]) -> Claim {
        Claim {
            id: id.to_string(),
            status: status.to_string(),
            title: id.to_string(),
            tier: "projects".to_string(),
            about: about.iter().map(|value| value.to_string()).collect(),
            ..Claim::default()
        }
    }

    #[test]
    fn build_keeps_only_approved_claims_and_known_endpoints() {
        let registry = Registry::parse(
            b"version: 1\nsubjects:\n  tide-gauge:\n    kind: system\n    aliases: [estuary]\n  sensor:\n    kind: component\n    part_of: [tide-gauge]\n",
        );
        assert!(registry.problems.is_empty(), "{:?}", registry.problems);
        let mut approved = claim("clm_a", CLAIM_STATUS_APPROVED, &["estuary", "unknown"]);
        approved.supporting_claim_ids = vec!["clm_draft".to_string(), "clm_b".to_string()];
        approved.supersedes = vec!["clm_gone".to_string()];
        let other = claim("clm_b", CLAIM_STATUS_APPROVED, &["sensor"]);
        let draft = claim("clm_draft", CLAIM_STATUS_DRAFT, &["tide-gauge"]);
        let graph = Graph::build(&[approved, other, draft], &registry);
        let ids: Vec<&str> = graph.nodes.iter().map(|node| node.id.as_str()).collect();
        assert_eq!(ids, ["clm_a", "clm_b", "sensor", "tide-gauge"]);
        let edges: Vec<(&str, &str, &str)> = graph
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
        assert_eq!(
            edges,
            [
                ("clm_a", "tide-gauge", EDGE_ABOUT),
                ("clm_b", "clm_a", EDGE_SUPPORTS),
                ("clm_b", "sensor", EDGE_ABOUT),
                ("sensor", "tide-gauge", EDGE_PART_OF),
            ]
        );
        assert!(!graph.has_node("clm_draft"));
    }
}
