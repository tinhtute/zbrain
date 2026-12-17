//! Coverage diagnostics for the advisory ontology. Counts are computed from
//! verified approved claims only; unresolved questions come from the workspace
//! gap ledger and stay separate from factual claim counts.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::claims::{Claim, ClaimError, ClaimStore, CLAIM_STATUS_APPROVED};
use crate::index::graph::{Graph, EDGE_ABOUT, NODE_CLAIM};
use crate::ontology::Registry;
use crate::paths::Paths;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubjectCoverage {
    pub slug: String,
    pub approved_claim_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OntologyCoverage {
    pub factual_claim_count: usize,
    pub approved_claims_without_subject_count: usize,
    pub unused_subject_count: usize,
    pub unanswered_question_count: u64,
    pub subjects: Vec<SubjectCoverage>,
}

pub fn compute(
    claims: &[Claim],
    registry: &Registry,
    unanswered_question_count: u64,
) -> OntologyCoverage {
    let graph = Graph::build(claims, registry);
    let mut counts: BTreeMap<&str, usize> =
        graph.subjects().map(|node| (node.id.as_str(), 0)).collect();
    let mut filed: BTreeMap<&str, ()> = BTreeMap::new();
    for edge in graph.edges.iter().filter(|edge| edge.kind == EDGE_ABOUT) {
        if let Some(count) = counts.get_mut(edge.target.as_str()) {
            *count += 1;
            filed.insert(edge.source.as_str(), ());
        }
    }
    let factual_claim_count = claims
        .iter()
        .filter(|claim| claim.status == CLAIM_STATUS_APPROVED)
        .count();
    let approved_claims_without_subject_count = graph
        .nodes
        .iter()
        .filter(|node| node.kind == NODE_CLAIM && !filed.contains_key(node.id.as_str()))
        .count();
    let subjects: Vec<SubjectCoverage> = counts
        .into_iter()
        .map(|(slug, approved_claim_count)| SubjectCoverage {
            slug: slug.to_string(),
            approved_claim_count,
        })
        .collect();
    let unused_subject_count = subjects
        .iter()
        .filter(|subject| subject.approved_claim_count == 0)
        .count();
    OntologyCoverage {
        factual_claim_count,
        approved_claims_without_subject_count,
        unused_subject_count,
        unanswered_question_count,
        subjects,
    }
}

pub fn load(paths: &Paths, workspace: &str) -> Result<OntologyCoverage, ClaimError> {
    let registry = Registry::load(paths, workspace)?;
    let scan = ClaimStore::new(paths.clone()).scan_workspace_trusted(workspace)?;
    let unanswered =
        crate::coordination::gap_ledger_count(paths, workspace).map_err(crate::claims::message)?;
    Ok(compute(&scan.claims, &registry, unanswered))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_workspace_counts_are_zero() {
        let coverage = compute(&[], &Registry::default(), 0);
        assert_eq!(coverage.factual_claim_count, 0);
        assert_eq!(coverage.approved_claims_without_subject_count, 0);
        assert_eq!(coverage.unused_subject_count, 0);
        assert_eq!(coverage.unanswered_question_count, 0);
        assert!(coverage.subjects.is_empty());
    }

    #[test]
    fn counts_orphans_unused_subjects_and_questions_separately() {
        let registry = Registry::parse(
            br#"version: 1
subjects:
  used:
    kind: system
    aliases: [known]
  unused:
    kind: concept
"#,
        );
        let mut filed = Claim {
            id: "clm_a".into(),
            status: CLAIM_STATUS_APPROVED.into(),
            about: vec!["known".into()],
            ..Claim::default()
        };
        let orphan = Claim {
            id: "clm_b".into(),
            status: CLAIM_STATUS_APPROVED.into(),
            about: vec!["unknown".into()],
            ..Claim::default()
        };
        filed.status = CLAIM_STATUS_APPROVED.into();
        let coverage = compute(&[filed, orphan], &registry, 3);
        assert_eq!(coverage.factual_claim_count, 2);
        assert_eq!(coverage.approved_claims_without_subject_count, 1);
        assert_eq!(coverage.unused_subject_count, 1);
        assert_eq!(coverage.unanswered_question_count, 3);
        assert_eq!(
            coverage.subjects,
            vec![
                SubjectCoverage {
                    slug: "unused".into(),
                    approved_claim_count: 0,
                },
                SubjectCoverage {
                    slug: "used".into(),
                    approved_claim_count: 1,
                },
            ]
        );
    }
}
