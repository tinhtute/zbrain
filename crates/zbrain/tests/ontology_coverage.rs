//! ONT-22 ontology coverage diagnostics.

use zbrain::claims::{Claim, CLAIM_STATUS_APPROVED, CLAIM_STATUS_DRAFT};
use zbrain::ontology::Registry;
use zbrain::ontology_coverage::{compute, SubjectCoverage};

fn claim(id: &str, status: &str, about: &[&str]) -> Claim {
    Claim {
        id: id.into(),
        status: status.into(),
        about: about.iter().map(|value| value.to_string()).collect(),
        ..Claim::default()
    }
}

#[test]
fn coverage_reports_exact_orphans_unused_subjects_and_questions() {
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
    let coverage = compute(
        &[
            claim("clm_a", CLAIM_STATUS_APPROVED, &["known"]),
            claim("clm_b", CLAIM_STATUS_APPROVED, &[]),
            claim("clm_c", CLAIM_STATUS_APPROVED, &["unknown"]),
            claim("clm_d", CLAIM_STATUS_DRAFT, &["known"]),
        ],
        &registry,
        4,
    );
    assert_eq!(coverage.factual_claim_count, 3);
    assert_eq!(coverage.approved_claims_without_subject_count, 2);
    assert_eq!(coverage.unused_subject_count, 1);
    assert_eq!(coverage.unanswered_question_count, 4);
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

#[test]
fn empty_workspace_coverage_is_zero_without_division_errors() {
    let coverage = compute(&[], &Registry::default(), 0);
    assert_eq!(coverage.factual_claim_count, 0);
    assert_eq!(coverage.approved_claims_without_subject_count, 0);
    assert_eq!(coverage.unused_subject_count, 0);
    assert_eq!(coverage.unanswered_question_count, 0);
    assert!(coverage.subjects.is_empty());
}
