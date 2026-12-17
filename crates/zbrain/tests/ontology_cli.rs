//! Wave 1 ontology acceptance: registry compatibility, workspace profiles,
//! competency questions, and read-only/idempotent ontology CLI inspection.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use zbrain::claims::{Claim, ClaimStore, CLAIM_BASIS_OWNER, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::index::IndexStore;
use zbrain::mcp::gateway::ZbrainRegistry;
use zbrain::mcp::server::ToolRegistry;
use zbrain::ontology::{CompetencyQuestions, Registry, WorkspaceProfile};
use zbrain::paths::{Options, Paths};
use zbrain::workspace::create_workspace;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "zbrain-ontology-cli-{}-{}-{name}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn zbrain(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zbrain"))
        .args(args)
        .env("ZBRAIN_HOME", dir.join("runtime"))
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env("HOME", dir)
        .output()
        .unwrap()
}

fn zbrain_ok(dir: &Path, args: &[&str]) -> serde_json::Value {
    let output = zbrain(dir, args);
    assert!(
        output.status.success(),
        "zbrain {args:?} failed: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "zbrain {args:?} stdout is not json: {err}: {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn cli_workspace(name: &str) -> PathBuf {
    let dir = temp_dir(name);
    for args in [&["setup"][..], &["workspace", "create", "research"][..]] {
        let output = zbrain(&dir, args);
        assert!(
            output.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    dir
}

fn workspace_file(dir: &Path, workspace: &str, relative: &str) -> PathBuf {
    dir.join("runtime/workspaces")
        .join(workspace)
        .join(relative)
}

fn file_snapshot(root: &Path) -> BTreeMap<String, (Vec<u8>, u32)> {
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            for (name, value) in file_snapshot(&path) {
                files.insert(
                    format!("{}/{name}", path.file_name().unwrap().to_string_lossy()),
                    value,
                );
            }
        } else {
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            files.insert(
                path.file_name().unwrap().to_string_lossy().into_owned(),
                (std::fs::read(&path).unwrap(), mode),
            );
        }
    }
    files
}

#[test]
fn missing_registry_is_empty_and_v1_aliases_keep_resolving() {
    let dir = cli_workspace("missing-registry");
    let status = zbrain_ok(&dir, &["ontology", "status"]);
    assert_eq!(status["registry_present"], false);
    assert_eq!(status["subject_count"], 0);
    assert_eq!(status["registry_problems"], serde_json::json!([]));

    let registry = Registry::parse(
        b"version: 1\nsubjects:\n  deploy-pipeline:\n    kind: system\n    aliases: [Deploy, deployment]\n",
    );
    assert!(registry.problems.is_empty());
    for value in ["deploy-pipeline", "deploy", " Deployment "] {
        assert_eq!(
            registry.resolve(value).map(|subject| subject.slug.as_str()),
            Some("deploy-pipeline")
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn init_refuses_to_write_while_an_ontology_transition_is_pending() {
    let dir = cli_workspace("init-pending-transition");
    let after = b"version: 1\nsubjects: {}\n";
    zbrain::transition::write_pending_transition(
        &Paths::resolve(Options {
            cwd: None,
            home_dir: Some(dir.clone()),
            runtime_dir: Some(dir.join("runtime")),
        })
        .unwrap(),
        "research",
        zbrain::transition::PendingTransition {
            operation_id: "txn_ontology_init_test".into(),
            kind: "ontology-apply".into(),
            workspace: "research".into(),
            targets: vec![zbrain::transition::PendingTransitionTarget {
                path: "ontology/subjects.yaml".into(),
                preimage_sha256: zbrain::transition::TRANSITION_PREIMAGE_MISSING.into(),
                target_sha256: zbrain::transition::transition_sha256(after),
                target_bytes: after.to_vec(),
            }],
        },
    )
    .unwrap();
    let output = zbrain(&dir, &["ontology", "init"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("pending transition"), "{stderr}");
    assert!(!workspace_file(&dir, "research", "ontology/subjects.yaml").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn init_is_repeatable_and_status_writes_nothing() {
    let dir = cli_workspace("init-repeatable");
    let first = zbrain_ok(&dir, &["ontology", "init"]);
    assert_eq!(
        first["created"],
        serde_json::json!([
            "ontology/subjects.yaml",
            "ontology/profile.yaml",
            "ontology/competency.yaml"
        ])
    );
    assert_eq!(first["preserved"], serde_json::json!([]));

    let subjects = workspace_file(&dir, "research", "ontology/subjects.yaml");
    let custom = b"version: 1\nsubjects:\n  deploy-pipeline: {kind: system, aliases: [deploy]}\n";
    std::fs::write(&subjects, custom).unwrap();
    let before = file_snapshot(&dir.join("runtime/workspaces/research"));
    let status = zbrain_ok(&dir, &["ontology", "status"]);
    assert_eq!(status["subject_count"], 1);
    assert_eq!(status["alias_count"], 1);
    let after = file_snapshot(&dir.join("runtime/workspaces/research"));
    assert_eq!(before, after, "ontology status wrote workspace state");

    let second = zbrain_ok(&dir, &["ontology", "init"]);
    assert_eq!(second["created"], serde_json::json!([]));
    assert_eq!(
        second["preserved"],
        serde_json::json!([
            "ontology/subjects.yaml",
            "ontology/profile.yaml",
            "ontology/competency.yaml"
        ])
    );
    assert_eq!(std::fs::read(&subjects).unwrap(), custom);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn workspace_profiles_are_independent_and_validate_reports_malformed_input() {
    let dir = cli_workspace("profiles-independent");
    let output = zbrain(&dir, &["workspace", "create", "other"]);
    assert!(output.status.success());
    for workspace in ["research", "other"] {
        zbrain_ok(&dir, &["ontology", "init", "--workspace", workspace]);
    }
    std::fs::write(
        workspace_file(&dir, "research", "ontology/profile.yaml"),
        "version: 1\nallowed_kinds: [system]\n",
    )
    .unwrap();
    std::fs::write(
        workspace_file(&dir, "other", "ontology/profile.yaml"),
        "version: 1\nallowed_kinds: [concept]\n",
    )
    .unwrap();

    let research = zbrain_ok(&dir, &["ontology", "status", "--workspace", "research"]);
    let other = zbrain_ok(&dir, &["ontology", "status", "--workspace", "other"]);
    assert_eq!(research["allowed_kinds"], serde_json::json!(["system"]));
    assert_eq!(other["allowed_kinds"], serde_json::json!(["concept"]));

    std::fs::write(
        workspace_file(&dir, "research", "ontology/profile.yaml"),
        "version: 1\nallowed_kinds: [widget]\n",
    )
    .unwrap();
    let validation = zbrain_ok(&dir, &["ontology", "validate", "--workspace", "research"]);
    assert_eq!(validation["valid"], false);
    assert!(
        validation["profile_problems"]
            .as_str()
            .map(|text| text.contains("widget"))
            .unwrap_or_else(|| validation["profile_problems"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row.as_str().unwrap().contains("widget"))),
        "{}",
        validation
    );
    let _ = std::fs::remove_dir_all(dir);
}

fn at() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap()
}

struct LibraryFixture {
    dir: PathBuf,
    paths: Paths,
}

impl Drop for LibraryFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn library_fixture(name: &str) -> LibraryFixture {
    let dir = temp_dir(name);
    let mut paths = Paths::resolve(Options {
        cwd: Some(dir.join("project")),
        home_dir: Some(dir.clone()),
        runtime_dir: Some(dir.join("runtime")),
    })
    .unwrap();
    paths.key_dir = dir.join("xdg/zbrain-keys");
    ensure_config(&paths.config_file).unwrap();
    zbrain::assets::extract_bundled_assets(&paths).unwrap();
    zbrain::signing::KeyStore::init(&paths, at()).unwrap();
    create_workspace(&paths, "research", &FixedClock::new(at())).unwrap();
    LibraryFixture { dir, paths }
}

#[test]
fn competency_fixture_accepts_historical_answer_and_requires_current_gap() {
    let fixture = library_fixture("competency-eval");
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let claim = store
        .write_draft(
            "research",
            Claim {
                claim_type: OKF_CLAIM_TYPE.to_string(),
                id: "clm_a0000000000000000000000000000100".to_string(),
                tier: "projects".to_string(),
                status: CLAIM_STATUS_DRAFT.to_string(),
                title: "Canary Gate".to_string(),
                basis: CLAIM_BASIS_OWNER.to_string(),
                created_at: "2026-08-01T09:00:00Z".to_string(),
                created_by: "owner".to_string(),
                body: "canary gate holds each build\n".to_string(),
                ..Claim::default()
            },
        )
        .unwrap();
    let approved = store.approve("research", &claim.id).unwrap();
    let revoke_time = Utc.with_ymd_and_hms(2026, 8, 1, 11, 0, 0).unwrap();
    ClaimStore::with_clock(
        fixture.paths.clone(),
        Arc::new(FixedClock::new(revoke_time)),
    )
    .revoke("research", &approved.id, "owner withdrew the canary")
    .unwrap();
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();

    let text = format!(
        "version: 1\nevaluation:\n  - id: historical-canary\n    question: canary gate\n    expect_claims: [{}]\n    as_of: 2026-08-01T10:00:00Z\n  - id: revoked-current\n    question: canary gate\n    expect_gap: true\ndiscovery_inputs:\n  - Discover subsystem names.\n",
        approved.id
    );
    let questions = CompetencyQuestions::parse(text.as_bytes());
    assert!(questions.problems.is_empty(), "{:?}", questions.problems);
    assert_eq!(questions.discovery_inputs.len(), 1);
    let results = zbrain::eval::evaluate_competency_questions(
        &fixture.paths,
        "research",
        &questions.evaluation,
    )
    .unwrap();
    assert_eq!(results.len(), 2);
    assert!(results[0].pass, "historical result: {:?}", results[0]);
    assert_eq!(results[0].status, "ready");
    assert!(results[1].pass, "gap result: {:?}", results[1]);
    assert_eq!(results[1].status, "gap");
}

#[test]
fn competency_expected_claims_do_not_pass_when_query_is_blocked() {
    let fixture = library_fixture("competency-blocked");
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let first_id = "clm_a0000000000000000000000000000101";
    let second_id = "clm_b0000000000000000000000000000102";
    for (id, conflicts_with) in [
        (first_id, Vec::new()),
        (second_id, vec![first_id.to_string()]),
    ] {
        let claim = store
            .write_draft(
                "research",
                Claim {
                    claim_type: OKF_CLAIM_TYPE.to_string(),
                    id: id.to_string(),
                    tier: "projects".to_string(),
                    status: CLAIM_STATUS_DRAFT.to_string(),
                    title: format!("Conflict Canary {id}"),
                    basis: CLAIM_BASIS_OWNER.to_string(),
                    created_at: "2026-08-01T09:00:00Z".to_string(),
                    created_by: "owner".to_string(),
                    body: "shared conflict token memory\n".to_string(),
                    conflicts_with,
                    ..Claim::default()
                },
            )
            .unwrap();
        store.approve("research", &claim.id).unwrap();
    }
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();

    let text = format!(
        "version: 1\nevaluation:\n  - id: blocked-canary\n    question: shared conflict token\n    expect_claims: [{first_id}]\n"
    );
    let questions = CompetencyQuestions::parse(text.as_bytes());
    assert!(questions.problems.is_empty(), "{:?}", questions.problems);
    let results = zbrain::eval::evaluate_competency_questions(
        &fixture.paths,
        "research",
        &questions.evaluation,
    )
    .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].status, "blocked");
    assert!(
        results[0]
            .returned_claim_ids
            .iter()
            .any(|id| id == first_id),
        "{:?}",
        results[0]
    );
    assert!(!results[0].pass, "{:?}", results[0]);
}

#[test]
fn competency_parser_rejects_lowercase_timestamp_and_unknown_fields() {
    let lowercase = CompetencyQuestions::parse(
        b"version: 1\nevaluation:\n  - id: lowercase-time\n    question: canary\n    expect_claims: [clm_a0000000000000000000000000000100]\n    as_of: 2026-08-01t10:00:00z\n",
    );
    assert!(lowercase.evaluation.is_empty());
    assert!(
        lowercase
            .problems
            .iter()
            .any(|problem| problem.contains("RFC3339")),
        "{:?}",
        lowercase.problems
    );

    for invalid_as_of in [
        "2026-08-01T10:00:00+00:60",
        "2026-08-01T10:00:00.Z",
        "2016-12-31T23:59:60Z",
    ] {
        let text = format!(
            "version: 1\nevaluation:\n  - id: invalid-time\n    question: canary\n    expect_claims: [clm_a0000000000000000000000000000100]\n    as_of: {invalid_as_of}\n"
        );
        let parsed = CompetencyQuestions::parse(text.as_bytes());
        assert!(
            parsed.evaluation.is_empty(),
            "{invalid_as_of}: {:?}",
            parsed.evaluation
        );
        assert!(
            parsed
                .problems
                .iter()
                .any(|problem| problem.contains("RFC3339")),
            "{invalid_as_of}: {:?}",
            parsed.problems
        );
    }

    let unknown = CompetencyQuestions::parse(
        b"version: 1\nevaluation:\n  - id: unknown-field\n    question: canary\n    expect_claims: [clm_a0000000000000000000000000000100]\n    unexpected: true\n",
    );
    assert!(unknown.evaluation.is_empty());
    assert!(
        unknown
            .problems
            .iter()
            .any(|problem| problem.contains("unknown field")),
        "{:?}",
        unknown.problems
    );
}

#[test]
fn init_fails_closed_when_ontology_path_is_not_a_regular_file() {
    let dir = cli_workspace("init-directory-conflict");
    let ontology = workspace_file(&dir, "research", "ontology");
    std::fs::create_dir_all(ontology.join("profile.yaml")).unwrap();
    let output = zbrain(&dir, &["ontology", "init"]);
    assert!(
        !output.status.success(),
        "init unexpectedly succeeded: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("not a regular file"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn profile_load_missing_is_default_and_scoped_parse_is_workspace_local() {
    let default = WorkspaceProfile::default();
    assert!(default.allows_kind("system"));
    assert!(default.allows_kind("project"));
    let scoped = WorkspaceProfile::parse(b"version: 1\nallowed_kinds: [concept]\n");
    assert!(scoped.allows_kind("concept"));
    assert!(!scoped.allows_kind("system"));
}

#[test]
fn coverage_status_counts_orphans_unused_subjects_and_questions_separately() {
    let fixture = library_fixture("coverage-status");
    let ontology = fixture
        .paths
        .workspaces_dir
        .join("research")
        .join("ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    std::fs::write(
        ontology.join("subjects.yaml"),
        "version: 1\nsubjects:\n  used: {kind: system, aliases: [known]}\n  unused: {kind: concept}\n",
    )
    .unwrap();
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    for (id, title, about) in [
        (
            "clm_a0000000000000000000000000000200",
            "Filed Fact",
            vec!["known".to_string()],
        ),
        (
            "clm_a0000000000000000000000000000201",
            "Orphan Fact",
            Vec::new(),
        ),
    ] {
        let claim = store
            .write_draft(
                "research",
                Claim {
                    claim_type: OKF_CLAIM_TYPE.to_string(),
                    id: id.to_string(),
                    tier: "projects".to_string(),
                    status: CLAIM_STATUS_DRAFT.to_string(),
                    title: title.to_string(),
                    basis: CLAIM_BASIS_OWNER.to_string(),
                    created_at: "2026-08-01T09:00:00Z".to_string(),
                    created_by: "owner".to_string(),
                    body: format!("{title}\n"),
                    about,
                    ..Claim::default()
                },
            )
            .unwrap();
        store.approve("research", &claim.id).unwrap();
    }
    let control = fixture
        .paths
        .workspaces_dir
        .join("research")
        .join(".zbrain");
    std::fs::create_dir_all(&control).unwrap();
    std::fs::write(
        control.join("gap-ledger.jsonl"),
        "{\"query\":\"one\"}\n{\"query\":\"two\"}\n",
    )
    .unwrap();

    let status = zbrain_ok(
        &fixture.dir,
        &["ontology", "status", "--workspace", "research"],
    );
    assert_eq!(status["coverage"]["factual_claim_count"], 2);
    assert_eq!(
        status["coverage"]["approved_claims_without_subject_count"],
        1
    );
    assert_eq!(status["coverage"]["unused_subject_count"], 1);
    assert_eq!(status["coverage"]["unanswered_question_count"], 2);
    assert_eq!(
        status["coverage"]["subjects"],
        serde_json::json!([
            {"slug":"unused","approved_claim_count":0},
            {"slug":"used","approved_claim_count":1}
        ])
    );

    let registry = ZbrainRegistry::new(fixture.paths.clone(), Box::new(FixedClock::new(at())));
    let result = registry
        .call_tool(
            "ontology_status",
            Some(&serde_json::json!({"workspace":"research"})),
        )
        .unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    let mcp: serde_json::Value = serde_json::from_str(&result.content[0].text).unwrap();
    assert_eq!(mcp["coverage"], status["coverage"]);

    create_workspace(&fixture.paths, "empty", &FixedClock::new(at())).unwrap();
    let empty = zbrain_ok(
        &fixture.dir,
        &["ontology", "status", "--workspace", "empty"],
    );
    assert_eq!(empty["coverage"]["factual_claim_count"], 0);
    assert_eq!(
        empty["coverage"]["approved_claims_without_subject_count"],
        0
    );
    assert_eq!(empty["coverage"]["unused_subject_count"], 0);
}

#[test]
fn coverage_failure_is_advisory_and_does_not_hide_configuration_diagnostics() {
    let dir = cli_workspace("coverage-warning");
    let ontology = dir.join("runtime/workspaces/research/ontology");
    std::fs::create_dir_all(&ontology).unwrap();
    std::fs::write(ontology.join("subjects.yaml"), "version: 2\nsubjects: {}\n").unwrap();
    let control = dir.join("runtime/workspaces/research/.zbrain");
    std::fs::create_dir_all(control.join("gap-ledger.jsonl")).unwrap();

    let status = zbrain_ok(&dir, &["ontology", "status", "--workspace", "research"]);
    assert!(!status["registry_problems"].as_array().unwrap().is_empty());
    assert!(status["coverage"].is_null(), "{status}");
    assert!(status["coverage_problem"]
        .as_str()
        .is_some_and(|problem| !problem.is_empty()));

    let validate = zbrain_ok(&dir, &["ontology", "validate", "--workspace", "research"]);
    assert_eq!(validate["valid"], false);
    assert!(!validate["registry_problems"].as_array().unwrap().is_empty());

    let _ = std::fs::remove_dir_all(dir);
}
