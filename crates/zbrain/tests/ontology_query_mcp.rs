//! ONT-15 bounded read-only MCP ontology subject query.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use zbrain::claims::{Claim, ClaimStore, CLAIM_BASIS_OWNER, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::index::IndexStore;
use zbrain::mcp::gateway::ZbrainRegistry;
use zbrain::mcp::server::ToolRegistry;
use zbrain::paths::{Options, Paths};
use zbrain::workspace::create_workspace;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    dir: PathBuf,
    paths: Paths,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn at() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 2, 9, 0, 0).unwrap()
}

fn fixture(name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "zbrain-ontology-query-{}-{}-{name}",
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
    create_workspace(&paths, "research", &FixedClock::new(at())).unwrap();
    create_workspace(&paths, "secret", &FixedClock::new(at())).unwrap();
    zbrain::signing::KeyStore::init(&paths, at()).unwrap();
    Fixture { dir, paths }
}

fn write_subjects(fixture: &Fixture) {
    let dir = fixture.paths.workspaces_dir.join("research/ontology");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("subjects.yaml"),
        r#"version: 1
subjects:
  root-system:
    kind: system
    aliases: [Root Hub]
  middle-system:
    kind: component
    part_of: [root-system]
  leaf-system:
    kind: component
    part_of: [middle-system]
  far-system:
    kind: component
    part_of: [leaf-system]
  cycle-a:
    kind: concept
    depends_on: [cycle-b]
  cycle-b:
    kind: concept
    depends_on: [cycle-a]
"#,
    )
    .unwrap();
}

fn approve(
    fixture: &Fixture,
    workspace: &str,
    id: &str,
    title: &str,
    about: &[&str],
    stale_after: &str,
) {
    let store = ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())));
    let claim = store
        .write_draft(
            workspace,
            Claim {
                claim_type: OKF_CLAIM_TYPE.into(),
                id: id.into(),
                tier: "projects".into(),
                status: CLAIM_STATUS_DRAFT.into(),
                title: title.into(),
                basis: CLAIM_BASIS_OWNER.into(),
                created_at: "2026-08-02T09:00:00Z".into(),
                created_by: "owner".into(),
                body: format!("{title}\n"),
                about: about.iter().map(|value| value.to_string()).collect(),
                stale_after: stale_after.into(),
                ..Claim::default()
            },
        )
        .unwrap();
    store.approve(workspace, &claim.id).unwrap();
}

fn prepare(name: &str) -> Fixture {
    let fixture = fixture(name);
    write_subjects(&fixture);
    approve(
        &fixture,
        "research",
        "clm_a0000000000000000000000000000102",
        "Middle Fact",
        &["middle-system"],
        "",
    );
    approve(
        &fixture,
        "research",
        "clm_a0000000000000000000000000000103",
        "Leaf Fact",
        &["leaf-system"],
        "",
    );
    approve(
        &fixture,
        "research",
        "clm_a0000000000000000000000000000104",
        "Far Fact",
        &["far-system"],
        "",
    );
    approve(
        &fixture,
        "research",
        "clm_a0000000000000000000000000000105",
        "Stale Fact",
        &["middle-system"],
        "2026-08-01T00:00:00Z",
    );
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    fixture
}

fn registry(fixture: &Fixture) -> ZbrainRegistry {
    ZbrainRegistry::new(fixture.paths.clone(), Box::new(FixedClock::new(at())))
}

fn call(registry: &ZbrainRegistry, arguments: serde_json::Value) -> serde_json::Value {
    let result = registry
        .call_tool("ontology_query", Some(&arguments))
        .unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    serde_json::from_str(&result.content[0].text).unwrap()
}

#[test]
fn ontology_query_returns_bounded_advisory_links_and_verified_claim_identities() {
    let fixture = prepare("query");
    let registry = registry(&fixture);
    let output = call(
        &registry,
        serde_json::json!({
            "workspace": "research",
            "subject": "root hub",
            "max_depth": 2,
            "max_fanout": 16
        }),
    );
    assert_eq!(output["advisory"], true);
    assert_eq!(output["matches"], serde_json::json!(["root-system"]));
    let subjects: Vec<&str> = output["subjects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|subject| subject["slug"].as_str().unwrap())
        .collect();
    assert_eq!(subjects, ["root-system", "middle-system", "leaf-system"]);
    assert!(output["edges"]
        .as_array()
        .unwrap()
        .iter()
        .all(|edge| edge["advisory"] == true));
    let claims: Vec<&str> = output["supporting_claims"]
        .as_array()
        .unwrap()
        .iter()
        .map(|claim| claim["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        claims,
        [
            "clm_a0000000000000000000000000000102",
            "clm_a0000000000000000000000000000103"
        ]
    );
    assert!(!claims.contains(&"clm_a0000000000000000000000000000104"));
    assert!(!claims.contains(&"clm_a0000000000000000000000000000105"));
    assert!(output["supporting_claims"].to_string().contains("title"));
    assert!(!output["supporting_claims"]
        .to_string()
        .contains("middle fact"));
}

#[test]
fn unknown_subjects_return_no_matches_and_cycles_terminate_within_caps() {
    let fixture = prepare("unknown-cycle");
    let registry = registry(&fixture);
    let unknown = call(
        &registry,
        serde_json::json!({"workspace":"research","subject":"no such subject"}),
    );
    assert_eq!(unknown["matches"], serde_json::json!([]));
    assert_eq!(unknown["subjects"], serde_json::json!([]));
    assert_eq!(unknown["edges"], serde_json::json!([]));
    assert_eq!(unknown["supporting_claims"], serde_json::json!([]));

    let cyclic = call(
        &registry,
        serde_json::json!({
            "workspace":"research",
            "subject":"cycle-a",
            "max_depth":100,
            "max_fanout":100
        }),
    );
    assert_eq!(cyclic["max_depth"], 8);
    assert_eq!(cyclic["max_fanout"], 64);
    let subjects: Vec<&str> = cyclic["subjects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|subject| subject["slug"].as_str().unwrap())
        .collect();
    assert_eq!(subjects, ["cycle-a", "cycle-b"]);
}

#[test]
fn ontology_query_schema_and_workspace_boundary_are_explicit() {
    let fixture = prepare("boundary");
    approve(
        &fixture,
        "secret",
        "clm_b0000000000000000000000000000102",
        "Secret Fact",
        &["middle-system"],
        "",
    );
    IndexStore::new(fixture.paths.clone())
        .rebuild("secret")
        .unwrap();
    let registry = registry(&fixture);

    let missing = registry
        .call_tool(
            "ontology_query",
            Some(&serde_json::json!({"workspace":"research"})),
        )
        .unwrap();
    assert!(missing.is_error);
    let unknown_field = registry
        .call_tool(
            "ontology_query",
            Some(&serde_json::json!({"workspace":"research","subject":"root","extra":true})),
        )
        .unwrap();
    assert!(unknown_field.is_error);

    let research = call(
        &registry,
        serde_json::json!({"workspace":"research","subject":"root-system"}),
    );
    assert!(!research.to_string().contains("Secret Fact"));
    assert!(!research
        .to_string()
        .contains("clm_b0000000000000000000000000000102"));
}

#[test]
fn exact_punctuation_aliases_and_collision_decisions_are_respected() {
    let fixture = fixture("punctuation");
    let dir = fixture.paths.workspaces_dir.join("research/ontology");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("subjects.yaml"),
        r#"version: 1
subjects:
  plus:
    kind: concept
    aliases: [C++]
  sharp:
    kind: concept
    aliases: [C#]
  marker:
    kind: concept
    aliases: [++]
  alpha:
    kind: concept
  harbor:
    kind: concept
    depends_on: [alpha]
  pier:
    kind: concept
    aliases: [harbor]
"#,
    )
    .unwrap();
    approve(
        &fixture,
        "research",
        "clm_a0000000000000000000000000000201",
        "Plus Fact",
        &["C++"],
        "",
    );
    approve(
        &fixture,
        "research",
        "clm_a0000000000000000000000000000202",
        "Sharp Fact",
        &["C#"],
        "",
    );
    approve(
        &fixture,
        "research",
        "clm_a0000000000000000000000000000203",
        "Marker Fact",
        &["++"],
        "",
    );
    approve(
        &fixture,
        "research",
        "clm_a0000000000000000000000000000204",
        "Alpha Fact",
        &["alpha"],
        "",
    );
    IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    let registry = registry(&fixture);

    let plus = call(
        &registry,
        serde_json::json!({"workspace":"research","subject":"C++"}),
    );
    assert_eq!(plus["matches"], serde_json::json!(["plus"]));
    assert!(plus
        .to_string()
        .contains("clm_a0000000000000000000000000000201"));
    assert!(!plus
        .to_string()
        .contains("clm_a0000000000000000000000000000202"));

    let sharp = call(
        &registry,
        serde_json::json!({"workspace":"research","subject":"C#"}),
    );
    assert_eq!(sharp["matches"], serde_json::json!(["sharp"]));
    assert!(sharp
        .to_string()
        .contains("clm_a0000000000000000000000000000202"));

    let marker = call(
        &registry,
        serde_json::json!({"workspace":"research","subject":"++"}),
    );
    assert_eq!(marker["matches"], serde_json::json!(["marker"]));
    assert!(marker
        .to_string()
        .contains("clm_a0000000000000000000000000000203"));

    let plus_longer = call(
        &registry,
        serde_json::json!({"workspace":"research","subject":"C++ guide"}),
    );
    assert_eq!(plus_longer["matches"], serde_json::json!(["plus"]));
    assert!(!plus_longer
        .to_string()
        .contains("clm_a0000000000000000000000000000202"));
    let sharp_longer = call(
        &registry,
        serde_json::json!({"workspace":"research","subject":"C# guide"}),
    );
    assert_eq!(sharp_longer["matches"], serde_json::json!(["sharp"]));
    assert!(!sharp_longer
        .to_string()
        .contains("clm_a0000000000000000000000000000201"));
    let marker_longer = call(
        &registry,
        serde_json::json!({"workspace":"research","subject":"++ guide"}),
    );
    assert_eq!(marker_longer["matches"], serde_json::json!(["marker"]));
    for text in ["(++)", "++?", "(++) guide"] {
        let enclosed = call(
            &registry,
            serde_json::json!({"workspace":"research","subject":text}),
        );
        assert_eq!(enclosed["matches"], serde_json::json!(["marker"]), "{text}");
    }

    let collided = call(
        &registry,
        serde_json::json!({"workspace":"research","subject":"harbor"}),
    );
    assert_eq!(collided["matches"], serde_json::json!([]));
    assert_eq!(collided["subjects"], serde_json::json!([]));
    assert!(!collided
        .to_string()
        .contains("clm_a0000000000000000000000000000204"));
}

#[test]
fn unindexed_probe_and_numeric_bounds_do_not_write_or_misread_schema() {
    let fixture = prepare("numeric-lock");
    zbrain::workspace::create_workspace(&fixture.paths, "virgin", &FixedClock::new(at())).unwrap();
    let registry = registry(&fixture);

    let missing = registry
        .call_tool(
            "ontology_query",
            Some(&serde_json::json!({"workspace":"virgin","subject":"abc"})),
        )
        .unwrap();
    assert!(missing.is_error);
    let dot_zbrain = fixture.paths.workspaces_dir.join("virgin").join(".zbrain");
    assert!(!dot_zbrain.join("coordination.lock").exists());
    assert!(!dot_zbrain.exists());

    let float_integer = call(
        &registry,
        serde_json::json!({"workspace":"research","subject":"root-system","max_depth":1.0}),
    );
    assert_eq!(float_integer["max_depth"], 1);
    let huge = call(
        &registry,
        serde_json::json!({
            "workspace":"research",
            "subject":"root-system",
            "max_fanout":9223372036854775808u64
        }),
    );
    assert_eq!(huge["max_fanout"], 64);

    for name in ["max_depth", "max_fanout"] {
        let zero = registry
            .call_tool(
                "ontology_query",
                Some(&serde_json::json!({
                    "workspace":"research",
                    "subject":"root-system",
                    name: 0
                })),
            )
            .unwrap();
        assert!(zero.is_error, "{name} accepted zero: {zero:?}");
    }

    let fractional = registry
        .call_tool(
            "ontology_query",
            Some(&serde_json::json!({
                "workspace":"research",
                "subject":"root-system",
                "max_depth":1.5
            })),
        )
        .unwrap();
    assert!(fractional.is_error);
}
