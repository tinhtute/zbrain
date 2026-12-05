//! Slim graph phase 1 (plan R9/R10): `zbrain.about`, the subject registry,
//! the graph tables built from the verified scan, and the derived
//! "Where to start" map. Every test runs in a temp ZBRAIN_HOME with a temp
//! owner key directory.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use zbrain::claims::{
    write_claim_atomic, Claim, ClaimStore, CLAIM_BASIS_OWNER, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE,
};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::index::graph::{Graph, EDGE_ABOUT, NODE_CLAIM, NODE_SUBJECT};
use zbrain::index::IndexStore;
use zbrain::map::MAP_MAX_LINES;
use zbrain::mcp::transport::MemoryTransport;
use zbrain::mcp::{McpOptions, Server, ZbrainRegistry};
use zbrain::paths::{Options, Paths};
use zbrain::workspace::create_workspace;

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
    Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap()
}

fn fixture(name: &str) -> Fixture {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "zbrain-slim-graph-{}-{}-{name}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut paths = Paths::resolve(Options {
        cwd: Some(dir.join("project")),
        home_dir: Some(dir.clone()),
        runtime_dir: Some(dir.join(".zbrain")),
    })
    .unwrap();
    paths.key_dir = dir.join("xdg/zbrain-keys");
    ensure_config(&paths.config_file).unwrap();
    zbrain::assets::extract_bundled_assets(&paths).unwrap();
    create_workspace(&paths, "research", &FixedClock::new(at())).unwrap();
    zbrain::signing::KeyStore::init(&paths, at()).unwrap();
    Fixture { dir, paths }
}

fn store(fixture: &Fixture) -> ClaimStore {
    ClaimStore::with_clock(fixture.paths.clone(), Arc::new(FixedClock::new(at())))
}

fn draft(id: &str, title: &str, body: &str, about: &[&str]) -> Claim {
    Claim {
        claim_type: OKF_CLAIM_TYPE.to_string(),
        id: id.to_string(),
        tier: "projects".to_string(),
        status: CLAIM_STATUS_DRAFT.to_string(),
        title: title.to_string(),
        basis: CLAIM_BASIS_OWNER.to_string(),
        created_at: "2026-08-01T09:00:00Z".to_string(),
        created_by: "owner".to_string(),
        body: format!("{body}\n"),
        about: about.iter().map(|value| value.to_string()).collect(),
        ..Claim::default()
    }
}

fn approve(fixture: &Fixture, claim: Claim) -> Claim {
    let store = store(fixture);
    let created = store.write_draft("research", claim).unwrap();
    store.approve("research", &created.id).unwrap()
}

fn claim_path(fixture: &Fixture, claim: &Claim) -> PathBuf {
    fixture
        .paths
        .workspaces_dir
        .join("research/wiki")
        .join(&claim.path)
}

/// `about` is outside the digest and the signed message: tagging an approved
/// claim after approval keeps it trusted.
#[test]
fn about_edit_keeps_approval_trusted() {
    let fixture = fixture("about-edit");
    let approved = approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000001",
            "Canary Gate",
            "canary gate holds each build",
            &[],
        ),
    );
    let tagged = Claim {
        about: vec!["release-train".to_string()],
        ..approved.clone()
    };
    write_claim_atomic(&claim_path(&fixture, &approved), &tagged).unwrap();
    let trusted = store(&fixture)
        .read_trusted("research", &approved.id)
        .unwrap();
    assert_eq!(trusted.about, vec!["release-train"]);
    assert_eq!(trusted.verified_digest, approved.verified_digest);
    assert_eq!(trusted.verified_sig, approved.verified_sig);
}

const SUBJECTS: &str = "version: 1
subjects:
  tide-gauge:
    kind: system
    aliases: [hydrology, estuary]
  kiln-firing:
    kind: concept
    aliases: [ceramics]
";

fn write_subjects(fixture: &Fixture, text: &str) {
    let dir = fixture.paths.workspaces_dir.join("research/ontology");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("subjects.yaml"), text).unwrap();
}

fn reindex(fixture: &Fixture) -> Graph {
    let index = IndexStore::new(fixture.paths.clone());
    index.rebuild("research").unwrap();
    let conn = rusqlite::Connection::open(index.database_path("research").unwrap()).unwrap();
    Graph::read(&conn).unwrap()
}

/// Graph nodes come from the verified scan only: approved claims and registry
/// subjects. Drafts never become nodes, even when they carry `about`.
#[test]
fn drafts_are_excluded_from_the_graph() {
    let fixture = fixture("drafts-excluded");
    write_subjects(&fixture, SUBJECTS);
    let approved = approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000002",
            "Sensor Calibration",
            "sensor calibration drifts",
            &["estuary"],
        ),
    );
    let pending = store(&fixture)
        .write_draft(
            "research",
            draft(
                "clm_a0000000000000000000000000000003",
                "Silt Buildup",
                "silt buildup clogs intake",
                &["tide-gauge"],
            ),
        )
        .unwrap();
    let graph = reindex(&fixture);
    let nodes: Vec<(&str, &str)> = graph
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node.kind.as_str()))
        .collect();
    assert_eq!(
        nodes,
        [
            (approved.id.as_str(), NODE_CLAIM),
            ("kiln-firing", NODE_SUBJECT),
            ("tide-gauge", NODE_SUBJECT),
        ]
    );
    assert!(!graph.has_node(&pending.id));
    assert_eq!(graph.edges.len(), 1);
    assert_eq!(graph.edges[0].source, approved.id);
    assert_eq!(graph.edges[0].target, "tide-gauge");
    assert_eq!(graph.edges[0].kind, EDGE_ABOUT);
}

fn map_text(fixture: &Fixture) -> String {
    let path = IndexStore::new(fixture.paths.clone())
        .map_path("research")
        .unwrap();
    std::fs::read_to_string(path).unwrap()
}

/// The "Where to start" map is a deterministic snapshot of subjects, aliases
/// and approved-claim counts. Drafts do not count.
#[test]
fn map_snapshot_lists_subjects_aliases_and_counts() {
    let fixture = fixture("map-snapshot");
    write_subjects(&fixture, SUBJECTS);
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000004",
            "Sensor Calibration",
            "sensor calibration drifts",
            &["estuary"],
        ),
    );
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000005",
            "Canary Gate",
            "canary gate holds each build",
            &[],
        ),
    );
    store(&fixture)
        .write_draft(
            "research",
            draft(
                "clm_a0000000000000000000000000000006",
                "Glaze Recipe",
                "glaze recipe needs cone six",
                &["kiln-firing"],
            ),
        )
        .unwrap();
    reindex(&fixture);
    assert_eq!(
        map_text(&fixture),
        "# Where to start: research

Derived by `zbrain reindex` from approved claims; navigation only, not trusted memory.

## Subjects

- tide-gauge (system): 1 claim; aliases: estuary, hydrology
- kiln-firing (concept): 0 claims; aliases: ceramics
- (no subject): 1 claim
"
    );
}

/// More subjects than fit: the map stays within the line cap and says how
/// many subjects it left out.
#[test]
fn map_stays_within_line_cap() {
    let fixture = fixture("map-cap");
    let mut registry = String::from("version: 1\nsubjects:\n");
    for index in 0..45 {
        registry.push_str(&format!("  subject-{index:02}:\n    kind: concept\n"));
    }
    write_subjects(&fixture, &registry);
    reindex(&fixture);
    let text = map_text(&fixture);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(MAP_MAX_LINES, 40);
    assert_eq!(lines.len(), MAP_MAX_LINES, "{text}");
    assert_eq!(lines[6], "- subject-00 (concept): 0 claims");
    assert_eq!(
        lines[MAP_MAX_LINES - 1],
        "- 12 more subjects in ontology/subjects.yaml"
    );
}

/// The map is a derived index artifact: owner-only 0600 under indexes/,
/// never under wiki/.
#[test]
fn map_is_owner_only_and_outside_wiki() {
    let fixture = fixture("map-mode");
    write_subjects(&fixture, SUBJECTS);
    reindex(&fixture);
    let path = IndexStore::new(fixture.paths.clone())
        .map_path("research")
        .unwrap();
    assert_eq!(path, fixture.paths.indexes_dir.join("research.map.md"));
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let mut stack = vec![fixture.paths.workspaces_dir.join("research")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            } else {
                let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
                assert!(
                    !text.contains("Where to start"),
                    "map content leaked into {}",
                    entry.path().display()
                );
            }
        }
    }
}

fn memory_ask(fixture: &Fixture, query: &str) -> String {
    let call = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {"name": "memory_ask", "arguments": {"workspace": "research", "query": query}},
    });
    let requests = format!(
        "{}\n{}\n{call}\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"zbrain-test","version":"0"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    );
    let registry = ZbrainRegistry::new(fixture.paths.clone(), Box::new(FixedClock::new(at())));
    let mut server = Server::new(
        registry,
        McpOptions {
            version: "test".to_string(),
            ..Default::default()
        },
    );
    let mut transport = MemoryTransport::with_requests(requests.into_bytes());
    server.run(&mut transport).unwrap();
    String::from_utf8(transport.into_writer()).unwrap()
}

fn ask(fixture: &Fixture, query: &str) -> serde_json::Value {
    let response = zbrain::query::trusted_query(
        &fixture.paths,
        zbrain::query::TrustedQueryOptions {
            workspace: "research".to_string(),
            query: query.to_string(),
            limit: 10,
            ..Default::default()
        },
    )
    .unwrap();
    serde_json::to_value(&response).unwrap()
}

/// ask and memory_ask never read or return the map: a query that matches
/// only map text is a gap, and no response names the map.
#[test]
fn map_is_absent_from_ask_and_memory_ask() {
    let fixture = fixture("map-absent");
    write_subjects(&fixture, SUBJECTS);
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000007",
            "Sensor Calibration",
            "sensor calibration drifts",
            &["estuary"],
        ),
    );
    reindex(&fixture);
    assert!(map_text(&fixture).contains("Where to start"));
    for query in ["where start", "navigation", "kiln firing", "ceramics"] {
        let lib = ask(&fixture, query);
        assert_eq!(lib["status"], "gap", "{query}: {lib}");
        let mcp = memory_ask(&fixture, query);
        assert!(mcp.contains(r#""status":"gap""#), "{query}: {mcp}");
        for raw in [lib.to_string(), mcp] {
            assert!(!raw.contains("map.md"), "{query}: {raw}");
            assert!(!raw.contains("Where to start"), "{query}: {raw}");
        }
    }
}

/// An alias in a query resolves to the subject: claims about the subject (by
/// slug or by any alias) match, through both lib ask and MCP memory_ask.
#[test]
fn alias_resolves_to_subject() {
    let fixture = fixture("alias");
    write_subjects(&fixture, SUBJECTS);
    let by_alias = approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000008",
            "Sensor Calibration",
            "sensor calibration drifts",
            &["estuary"],
        ),
    );
    let by_slug = approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000009",
            "Datum Shift",
            "datum shift requires survey",
            &["tide-gauge"],
        ),
    );
    reindex(&fixture);
    let lib = ask(&fixture, "hydrology");
    assert_eq!(lib["status"], "ready", "{lib}");
    let mut ids: Vec<&str> = lib["claims"]
        .as_array()
        .unwrap()
        .iter()
        .map(|claim| claim["id"].as_str().unwrap())
        .collect();
    ids.sort();
    assert_eq!(ids, [by_alias.id.as_str(), by_slug.id.as_str()]);
    let mcp = memory_ask(&fixture, "hydrology");
    assert!(
        mcp.contains(&by_alias.id) && mcp.contains(&by_slug.id),
        "{mcp}"
    );
}

/// A colliding alias has no winner: it is dropped from every subject, a
/// warning names it, and a query by that alias is a gap (never ready, never
/// a different claim), through both lib ask and MCP memory_ask. Claims
/// tagged with the dropped alias add nothing to search either.
#[test]
fn colliding_alias_query_is_gap() {
    let fixture = fixture("alias-collision");
    write_subjects(
        &fixture,
        "version: 1
subjects:
  tide-gauge:
    kind: system
    aliases: [harbor]
  kiln-firing:
    kind: concept
    aliases: [harbor]
",
    );
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000010",
            "Sensor Calibration",
            "sensor calibration drifts",
            &["tide-gauge"],
        ),
    );
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000011",
            "Glaze Recipe",
            "glaze recipe needs cone six",
            &["harbor"],
        ),
    );
    let findings = zbrain::lint::structural_findings(&fixture.paths, "research").unwrap();
    assert!(
        findings
            .iter()
            .any(|finding| finding.contains("alias \"harbor\" collides across subjects")),
        "{findings:?}"
    );
    reindex(&fixture);
    let lib = ask(&fixture, "harbor");
    assert_eq!(lib["status"], "gap", "{lib}");
    let mcp = memory_ask(&fixture, "harbor");
    assert!(mcp.contains(r#""status":"gap""#), "{mcp}");
    assert!(map_text(&fixture).contains("- tide-gauge (system): 1 claim\n"));
}

/// An unparseable registry is an empty registry: lint names the problem,
/// reindex still succeeds with a clean state, and the map has no subjects.
/// The registry is a freshness input: editing `subjects.yaml` after a
/// reindex makes the index stale, so a removed alias cannot keep answering
/// ready from the old expansion. ask fails closed until the next reindex.
#[test]
fn registry_edit_makes_the_index_stale() {
    let fixture = fixture("registry-stale");
    write_subjects(
        &fixture,
        "version: 1
subjects:
  tide-gauge:
    kind: system
    aliases: [harbor]
",
    );
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000020",
            "Sensor Calibration",
            "sensor calibration drifts",
            &["tide-gauge"],
        ),
    );
    reindex(&fixture);
    assert_eq!(ask(&fixture, "harbor")["status"], "ready");

    write_subjects(
        &fixture,
        "version: 1
subjects:
  tide-gauge:
    kind: system
",
    );
    let stale = zbrain::query::trusted_query(
        &fixture.paths,
        zbrain::query::TrustedQueryOptions {
            workspace: "research".to_string(),
            query: "harbor".to_string(),
            limit: 10,
            ..Default::default()
        },
    );
    assert!(
        stale.is_err(),
        "stale registry must fail closed: {:?}",
        stale.map(|r| serde_json::to_value(&r).unwrap())
    );
    let mcp = memory_ask(&fixture, "harbor");
    assert!(!mcp.contains(r#""status":"ready""#), "{mcp}");

    reindex(&fixture);
    assert_eq!(ask(&fixture, "harbor")["status"], "gap");
}

#[test]
fn registry_created_after_index_makes_it_stale() {
    let fixture = fixture("registry-created");
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000021",
            "Sensor Calibration",
            "sensor calibration drifts",
            &["tide-gauge"],
        ),
    );
    reindex(&fixture);
    assert_eq!(ask(&fixture, "harbor")["status"], "gap");

    write_subjects(
        &fixture,
        "version: 1
subjects:
  tide-gauge:
    kind: system
    aliases: [harbor]
",
    );
    let stale = zbrain::query::trusted_query(
        &fixture.paths,
        zbrain::query::TrustedQueryOptions {
            workspace: "research".to_string(),
            query: "harbor".to_string(),
            limit: 10,
            ..Default::default()
        },
    );
    assert!(
        stale.is_err(),
        "new registry must fail closed until reindex"
    );

    reindex(&fixture);
    assert_eq!(ask(&fixture, "harbor")["status"], "ready");
}

#[test]
fn registry_deleted_after_index_makes_it_stale() {
    let fixture = fixture("registry-deleted");
    write_subjects(
        &fixture,
        "version: 1
subjects:
  tide-gauge:
    kind: system
    aliases: [harbor]
",
    );
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000022",
            "Sensor Calibration",
            "sensor calibration drifts",
            &["tide-gauge"],
        ),
    );
    reindex(&fixture);
    assert_eq!(ask(&fixture, "harbor")["status"], "ready");

    std::fs::remove_file(
        fixture
            .paths
            .workspaces_dir
            .join("research/ontology/subjects.yaml"),
    )
    .unwrap();
    let stale = zbrain::query::trusted_query(
        &fixture.paths,
        zbrain::query::TrustedQueryOptions {
            workspace: "research".to_string(),
            query: "harbor".to_string(),
            limit: 10,
            ..Default::default()
        },
    );
    assert!(
        stale.is_err(),
        "deleted registry must fail closed until reindex"
    );

    reindex(&fixture);
    assert_eq!(ask(&fixture, "harbor")["status"], "gap");
}

#[test]
fn symlinked_registry_is_ignored_and_index_stays_fresh() {
    let fixture = fixture("registry-symlink");
    let target = fixture.paths.workspaces_dir.join("subjects-elsewhere.yaml");
    std::fs::write(
        &target,
        "version: 1
subjects:
  tide-gauge:
    kind: system
    aliases: [harbor]
",
    )
    .unwrap();
    let dir = fixture.paths.workspaces_dir.join("research/ontology");
    std::fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(&target, dir.join("subjects.yaml")).unwrap();
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000023",
            "Sensor Calibration",
            "sensor calibration drifts",
            &["tide-gauge"],
        ),
    );
    reindex(&fixture);
    assert_eq!(ask(&fixture, "harbor")["status"], "gap");

    std::fs::write(
        &target,
        "version: 1
subjects:
  tide-gauge:
    kind: system
    aliases: [harbor, quay]
",
    )
    .unwrap();
    assert_eq!(ask(&fixture, "quay")["status"], "gap");
}

#[test]
fn unparseable_registry_is_empty_and_index_stays_clean() {
    let fixture = fixture("registry-unparseable");
    write_subjects(&fixture, "version: [1\nsubjects: {\n");
    approve(
        &fixture,
        draft(
            "clm_a0000000000000000000000000000012",
            "Canary Gate",
            "canary gate holds each build",
            &["tide-gauge"],
        ),
    );
    let findings = zbrain::lint::structural_findings(&fixture.paths, "research").unwrap();
    assert!(
        findings
            .iter()
            .any(|finding| finding.contains("ontology/subjects.yaml: cannot be parsed")),
        "{findings:?}"
    );
    let summary = IndexStore::new(fixture.paths.clone())
        .rebuild("research")
        .unwrap();
    assert_eq!(summary.rebuild_state, zbrain::index::REBUILD_STATUS_CLEAN);
    assert!(map_text(&fixture).contains("- No subjects yet"));
}
