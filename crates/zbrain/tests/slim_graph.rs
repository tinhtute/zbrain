//! Slim graph phase 1 (plan R9/R10): `zbrain.about`, the subject registry,
//! the graph tables built from the verified scan, and the derived
//! "Where to start" map. Every test runs in a temp ZBRAIN_HOME with a temp
//! owner key directory.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use zbrain::claims::{
    write_claim_atomic, Claim, ClaimStore, CLAIM_BASIS_OWNER, CLAIM_STATUS_DRAFT, OKF_CLAIM_TYPE,
};
use zbrain::clock::FixedClock;
use zbrain::config::ensure_config;
use zbrain::graph::{Graph, EDGE_ABOUT, NODE_CLAIM, NODE_SUBJECT};
use zbrain::index::IndexStore;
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
