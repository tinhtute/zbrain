//! ONT-27 held-out retrieval comparison with and without ontology metadata.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use zbrain::claims::{Claim, ClaimStore, CLAIM_BASIS_OWNER, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::eval::{compare_ontology_retrieval, score_query, summarize};
use zbrain::index::IndexStore;
use zbrain::paths::{Options, Paths};
use zbrain::query::{trusted_query, TrustedQueryOptions, QUERY_STATUS_BLOCKED, QUERY_STATUS_GAP};
use zbrain::workspace::create_workspace;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn at() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 2, 9, 0, 0).unwrap()
}

struct Fixture {
    dir: PathBuf,
    paths: Paths,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "zbrain-ontology-comparison-{}-{}-{name}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut paths = Paths::resolve(Options {
        cwd: Some(dir.join("project")),
        home_dir: Some(dir.clone()),
        runtime_dir: Some(dir.join("runtime")),
    })
    .unwrap();
    paths.key_dir = dir.join("xdg/zbrain-keys");
    ensure_config(&paths.config_file).unwrap();
    zbrain::assets::extract_bundled_assets(&paths).unwrap();
    create_workspace(&paths, "research", &FixedClock::new(at())).unwrap();
    zbrain::signing::KeyStore::init(&paths, at()).unwrap();

    let ontology = paths.workspaces_dir.join("research/ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    std::fs::write(
        ontology.join("subjects.yaml"),
        r#"version: 1
subjects:
  root-system:
    kind: system
  middle-system:
    kind: component
    part_of: [root-system]
  leaf-system:
    kind: component
    part_of: [middle-system]
  query-root:
    kind: system
    aliases: ["Query Portal"]
  query-child:
    kind: component
    part_of: [query-root]
"#,
    )
    .unwrap();
    Fixture { dir, paths }
}

fn approve(fixture: &Fixture, id: &str, title: &str, body: &str, about: &[&str]) {
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let draft = store
        .write_draft(
            "research",
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: id.into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: title.into(),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-08-02T09:00:00Z".into(),
                created_by: "owner".into(),
                body: format!("{body}\n"),
                about: about.iter().map(|value| value.to_string()).collect(),
                ..Claim::default()
            },
        )
        .unwrap();
    store.approve("research", &draft.id).unwrap();
}

fn heldout_fixture(name: &str) -> Fixture {
    let fixture = fixture(name);
    approve(
        &fixture,
        "clm_a0000000000000000000000000000301",
        "Direct Root",
        "needle direct fact",
        &["root-system"],
    );
    approve(
        &fixture,
        "clm_a0000000000000000000000000000302",
        "Middle Fact",
        "middle fact without the query token",
        &["middle-system"],
    );
    approve(
        &fixture,
        "clm_a0000000000000000000000000000303",
        "Leaf Fact",
        "leaf fact without the query token",
        &["leaf-system"],
    );
    approve(
        &fixture,
        "clm_a0000000000000000000000000000304",
        "Heldout Child",
        "child fact reachable only through subject navigation",
        &["query-child"],
    );
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    fixture
}

fn copy_tree(source: &std::path::Path, target: &std::path::Path) {
    std::fs::create_dir_all(target).unwrap();
    for entry in std::fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let destination = target.join(entry.file_name());
        let metadata = entry.metadata().unwrap();
        if metadata.is_dir() {
            copy_tree(&entry.path(), &destination);
        } else {
            std::fs::copy(entry.path(), &destination).unwrap();
        }
        std::fs::set_permissions(&destination, metadata.permissions()).unwrap();
    }
}

fn baseline_without_metadata(fixture: &Fixture, name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "zbrain-ontology-comparison-baseline-{}-{}-{name}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    copy_tree(&fixture.dir, &dir);
    let mut paths = Paths::resolve(Options {
        cwd: Some(dir.join("project")),
        home_dir: Some(dir.clone()),
        runtime_dir: Some(dir.join("runtime")),
    })
    .unwrap();
    paths.key_dir = dir.join("xdg/zbrain-keys");
    std::fs::remove_file(paths.workspaces_dir.join("research/ontology/subjects.yaml")).unwrap();
    IndexStore::new(paths.clone()).rebuild("research").unwrap();
    Fixture { dir, paths }
}

fn run_mode(
    fixture: &Fixture,
    questions: &[(&str, &str, Vec<String>)],
    ontology: bool,
) -> zbrain::eval::EvalSummary {
    let mut rows = Vec::new();
    for (id, text, relevant) in questions {
        let response = trusted_query(
            &fixture.paths,
            TrustedQueryOptions {
                workspace: "research".into(),
                query: (*text).into(),
                limit: 10,
                ontology,
                ..TrustedQueryOptions::default()
            },
        )
        .unwrap();
        let retrieved: Vec<String> = response
            .claims
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|claim| claim.id.clone())
            .collect();
        let mut row = score_query(id, text, &retrieved, relevant, 10);
        row.gap = response.status == QUERY_STATUS_GAP;
        row.blocked = response.status == QUERY_STATUS_BLOCKED;
        rows.push(row);
    }
    let blocked = rows.iter().filter(|row| row.blocked).count();
    let corpus_size = ClaimStore::new(fixture.paths.clone())
        .scan_workspace("research")
        .unwrap()
        .claims
        .len();
    summarize(corpus_size, 10, &rows, blocked, 1.0)
}

#[test]
fn identical_heldout_questions_report_recall_gaps_and_per_question_deltas() {
    let fixture = heldout_fixture("measured");
    let questions = vec![
        (
            "q1",
            "needle",
            vec![
                "clm_a0000000000000000000000000000301".to_string(),
                "clm_a0000000000000000000000000000302".to_string(),
                "clm_a0000000000000000000000000000303".to_string(),
            ],
        ),
        (
            "q2",
            "query portal",
            vec!["clm_a0000000000000000000000000000304".to_string()],
        ),
        ("q3", "absent heldout token", Vec::new()),
    ];
    let baseline_fixture = baseline_without_metadata(&fixture, "measured");
    let baseline = run_mode(&baseline_fixture, &questions, false);
    let ontology = run_mode(&fixture, &questions, true);
    let comparison = compare_ontology_retrieval(&baseline, &ontology);

    eprintln!(
        "comparison={:?}\nbaseline={:?}\nontology={:?}",
        comparison, baseline, ontology
    );
    assert!(comparison.aligned, "{}", comparison.failure);
    assert!(comparison.passed, "{}", comparison.failure);
    assert_eq!(comparison.total_questions, 3);
    assert_eq!(comparison.new_unsupported_trusted_answer_count, 0);
    assert!(comparison.recall_delta > 0.0, "{comparison:?}");
    assert!(comparison.baseline_gap_rate > comparison.ontology_gap_rate);

    let q1 = comparison
        .questions
        .iter()
        .find(|question| question.id == "q1")
        .unwrap();
    assert!(q1.recall_delta > 0.0);
    assert_eq!(q1.baseline_hits, 1);
    assert_eq!(q1.ontology_hits, 3);
    let q2 = comparison
        .questions
        .iter()
        .find(|question| question.id == "q2")
        .unwrap();
    assert!(q2.baseline_gap);
    assert!(!q2.ontology_gap);
    assert_eq!(q2.ontology_rank_first, 1);
    assert_eq!(q2.precision_delta, 1.0);
    let q3 = comparison
        .questions
        .iter()
        .find(|question| question.id == "q3")
        .unwrap();
    assert!(q3.baseline_gap);
    assert!(q3.ontology_gap);

    let first = serde_json::to_string(&comparison).unwrap();
    let second = serde_json::to_string(&comparison).unwrap();
    assert_eq!(first, second);
    assert!(first.find("\"q1\"").unwrap() < first.find("\"q2\"").unwrap());
    assert!(first.find("\"q2\"").unwrap() < first.find("\"q3\"").unwrap());
}

#[test]
fn a_new_unsupported_trusted_answer_fails_the_comparison_gate() {
    let relevant = vec!["relevant".to_string()];
    let baseline_row = score_query("q1", "question", &["relevant".into()], &relevant, 10);
    let ontology_row = score_query(
        "q1",
        "question",
        &["relevant".into(), "unsupported".into()],
        &relevant,
        10,
    );
    let baseline = summarize(2, 10, &[baseline_row], 0, 1.0);
    let ontology = summarize(2, 10, &[ontology_row], 0, 1.0);
    let comparison = compare_ontology_retrieval(&baseline, &ontology);

    assert!(!comparison.passed);
    assert_eq!(comparison.new_unsupported_trusted_answer_count, 1);
    assert!(comparison
        .failure
        .contains("new unsupported trusted answer"));
    assert!(comparison.questions[0].new_unsupported_trusted_answer);
}

#[test]
fn additional_irrelevant_claims_fail_even_when_both_answers_are_unsupported() {
    let relevant = vec!["relevant".to_string()];
    let baseline_row = score_query("q1", "question", &["old-irrelevant".into()], &relevant, 10);
    let ontology_row = score_query(
        "q1",
        "question",
        &[
            "old-irrelevant".into(),
            "relevant".into(),
            "new-irrelevant".into(),
        ],
        &relevant,
        10,
    );
    let baseline = summarize(3, 10, &[baseline_row], 0, 1.0);
    let ontology = summarize(3, 10, &[ontology_row], 0, 1.0);
    let comparison = compare_ontology_retrieval(&baseline, &ontology);

    assert!(comparison.aligned, "{}", comparison.failure);
    assert!(!comparison.passed);
    assert_eq!(comparison.new_unsupported_trusted_answer_count, 1);
    assert!(comparison.questions[0].baseline_unsupported);
    assert!(comparison.questions[0].ontology_unsupported);
    assert!(comparison.questions[0].new_unsupported_trusted_answer);
}

#[test]
fn misaligned_question_sets_fail_closed_instead_of_comparing_partial_rows() {
    let relevant = vec!["relevant".to_string()];
    let baseline_row = score_query("q1", "question", &["relevant".into()], &relevant, 10);
    let changed_text = score_query(
        "q1",
        "changed question",
        &["relevant".into()],
        &relevant,
        10,
    );
    let baseline_text = summarize(1, 10, std::slice::from_ref(&baseline_row), 0, 1.0);
    let ontology_text = summarize(1, 10, &[changed_text], 0, 1.0);
    let text_comparison = compare_ontology_retrieval(&baseline_text, &ontology_text);
    assert!(!text_comparison.aligned);
    assert!(!text_comparison.passed);

    let ontology_row = score_query("q2", "question", &["relevant".into()], &relevant, 10);
    let baseline = summarize(1, 10, &[baseline_row], 0, 1.0);
    let ontology = summarize(1, 10, &[ontology_row], 0, 1.0);
    let comparison = compare_ontology_retrieval(&baseline, &ontology);

    assert!(!comparison.aligned);
    assert!(!comparison.passed);
    assert!(comparison.questions.is_empty());
    assert!(comparison.failure.contains("not identical"));

    let wider_gold = vec!["relevant".to_string(), "other".to_string()];
    let changed_gold = score_query("q1", "question", &["relevant".into()], &wider_gold, 10);
    let ontology_gold = summarize(1, 10, &[changed_gold], 0, 1.0);
    assert!(!compare_ontology_retrieval(&baseline_text, &ontology_gold).aligned);

    let same_count_different_gold = vec!["other".to_string()];
    let changed_gold_id = score_query(
        "q1",
        "question",
        &["relevant".into()],
        &same_count_different_gold,
        10,
    );
    let ontology_gold_id = summarize(1, 10, &[changed_gold_id], 0, 1.0);
    assert!(!compare_ontology_retrieval(&baseline_text, &ontology_gold_id).aligned);

    let mut inflated_total = baseline_text.clone();
    inflated_total.total_queries += 1;
    assert!(!compare_ontology_retrieval(&baseline_text, &inflated_total).aligned);

    let mut changed_corpus = baseline_text.clone();
    changed_corpus.corpus_size += 1;
    assert!(!compare_ontology_retrieval(&baseline_text, &changed_corpus).aligned);

    let mut changed_limit = baseline_text.clone();
    changed_limit.limit += 1;
    assert!(!compare_ontology_retrieval(&baseline_text, &changed_limit).aligned);
}

#[test]
fn blocked_rows_are_counted_separately_from_gaps_and_unsupported_answers() {
    let fixture = heldout_fixture("blocked-rate");
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let conflicting = store
        .write_draft(
            "research",
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: "clm_a0000000000000000000000000000305".into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: "Conflicting Child".into(),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-08-02T09:00:00Z".into(),
                created_by: "owner".into(),
                body: "conflicting child fact reachable only through subject navigation\n".into(),
                about: vec!["query-child".into()],
                conflicts_with: vec!["clm_a0000000000000000000000000000304".into()],
                ..Claim::default()
            },
        )
        .unwrap();
    store.approve("research", &conflicting.id).unwrap();
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();

    let questions = vec![(
        "qblocked",
        "query portal",
        vec!["clm_a0000000000000000000000000000304".to_string()],
    )];
    let ontology = run_mode(&fixture, &questions, true);
    assert!(ontology.queries[0].blocked);
    assert!(!ontology.queries[0].gap);
    assert_eq!(ontology.blocked_rate, 1.0);

    let baseline_fixture = baseline_without_metadata(&fixture, "blocked-rate");
    let baseline = run_mode(&baseline_fixture, &questions, false);
    let comparison = compare_ontology_retrieval(&baseline, &ontology);
    assert!(comparison.aligned, "{}", comparison.failure);
    assert!(comparison.questions[0].ontology_blocked);
    assert!(!comparison.questions[0].ontology_unsupported);
}
