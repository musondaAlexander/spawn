//! GUARD G1: crate boundaries (AGENT.md §4.3, PLAN.md §4).
//!
//! RELEASE-BLOCKING and OWNED BY THE USER (AGENT.md §3.1). Do not modify this
//! file, or loosen any rule in it, without the user's explicit sign-off.
//!
//! Only `normal` and `build` dependency edges are checked: dev-dependencies
//! never ship. The graph is resolved with all features, for all platforms.

#![allow(
    clippy::unwrap_used,
    reason = "guard test; a panic is the desired failure mode"
)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use cargo_metadata::{CargoOpt, DependencyKind, MetadataCommand, PackageId};

/// Allowed *direct* internal dependencies of every workspace crate.
/// A workspace crate missing from this table fails G1: every new crate needs
/// a deliberate rule.
const ALLOWED_INTERNAL: &[(&str, &[&str])] = &[
    // Shared
    ("spawn-proto", &[]),
    ("spawn-core", &["spawn-proto"]),
    ("spawn-api", &[]),
    // Binaries
    ("spawn-agent", &["spawn-proto", "spawn-core"]),
    ("spawn-tray", &["spawn-proto", "spawn-core"]),
    ("spawn-cli", &["spawn-api", "spawn-core"]),
    // Orchestrator modules
    ("spawn-orch-kernel", &[]),
    ("spawn-orch-audit", &["spawn-orch-kernel"]),
    (
        "spawn-orch-registry",
        &["spawn-orch-kernel", "spawn-orch-audit"],
    ),
    ("spawn-orch-policy", &["spawn-orch-kernel"]),
    (
        "spawn-orch-relay",
        &["spawn-orch-kernel", "spawn-proto", "spawn-core"],
    ),
    (
        "spawn-orch-scheduler",
        &[
            "spawn-orch-kernel",
            "spawn-orch-audit",
            "spawn-orch-registry",
            "spawn-orch-policy",
            "spawn-orch-relay",
        ],
    ),
    ("spawn-orch-artifacts", &["spawn-orch-kernel"]),
    (
        "spawn-orch-tickets",
        &[
            "spawn-orch-kernel",
            "spawn-orch-audit",
            "spawn-orch-registry",
        ],
    ),
    // The assistant (user sign-off 2026-12-28): it reaches computers only
    // through the scheduler.
    (
        "spawn-orch-assistant",
        &[
            "spawn-orch-kernel",
            "spawn-orch-audit",
            "spawn-orch-registry",
            "spawn-orch-policy",
            "spawn-orch-scheduler",
            "spawn-orch-tickets",
        ],
    ),
    (
        "spawn-orch-web",
        &[
            "spawn-api",
            "spawn-orch-kernel",
            "spawn-orch-audit",
            "spawn-orch-registry",
            "spawn-orch-policy",
            "spawn-orch-relay",
            "spawn-orch-scheduler",
            "spawn-orch-artifacts",
            "spawn-orch-tickets",
            "spawn-orch-assistant",
        ],
    ),
    (
        "spawn-orchestrator",
        &[
            "spawn-core",
            "spawn-api",
            // One control program: the server includes the client commands
            // (user decision 2026-12-10). spawn-cli itself stays server-free.
            "spawn-cli",
            "spawn-orch-kernel",
            "spawn-orch-audit",
            "spawn-orch-registry",
            "spawn-orch-policy",
            "spawn-orch-relay",
            "spawn-orch-scheduler",
            "spawn-orch-artifacts",
            "spawn-orch-tickets",
            "spawn-orch-assistant",
            "spawn-orch-web",
        ],
    ),
    // Tooling
    ("xtask", &[]),
    ("spawn-architecture-tests", &[]),
];

/// Server-side crates: never in the agent, tray, CLI or the shared node crates.
const SERVER_ONLY: &[&str] = &[
    "axum",
    "sqlx",
    "askama",
    "rust-embed",
    "tower_governor",
    "metrics-exporter-prometheus",
    "tonic",
];

/// GUI crates: only the tray and the desktop app may pull these in.
const GUI_ONLY: &[&str] = &["eframe", "egui", "tray-icon", "winit", "gpui"];

/// Workspace crates whose *entire* dependency tree must exclude the listed crates.
const FORBIDDEN_TRANSITIVE: &[(&str, &[&[&str]])] = &[
    ("spawn-agent", &[SERVER_ONLY, GUI_ONLY]),
    ("spawn-tray", &[SERVER_ONLY]),
    ("spawn-cli", &[SERVER_ONLY, GUI_ONLY]),
    ("spawn-proto", &[SERVER_ONLY, GUI_ONLY]),
    ("spawn-core", &[SERVER_ONLY, GUI_ONLY]),
    ("spawn-api", &[SERVER_ONLY, GUI_ONLY]),
];

/// External crates that only the listed workspace crates may depend on *directly*.
const RESTRICTED_DIRECT: &[(&str, &[&str])] = &[
    // HTTP stays in the web layer; domain modules expose services, not routes.
    ("axum", &["spawn-orch-web", "spawn-orchestrator"]),
    // Each module owns its own tables; the web layer and relay never touch the DB.
    (
        "sqlx",
        &[
            "spawn-orch-kernel",
            "spawn-orch-audit",
            "spawn-orch-registry",
            "spawn-orch-policy",
            "spawn-orch-scheduler",
            "spawn-orch-artifacts",
            "spawn-orch-tickets",
            "spawn-orch-assistant",
        ],
    ),
    ("eframe", &["spawn-tray"]),
    ("egui", &["spawn-tray"]),
    ("tray-icon", &["spawn-tray"]),
    ("gpui", &["spawn-desktop"]),
];

/// The desktop app (user sign-off 2027-01-01) has a workspace of its own. It
/// is a client of the dashboard's address on this computer, so it knows the
/// HTTPS types and none of Spawn's other crates.
const DESKTOP_MANIFEST: &str = "crates/controller/spawn-desktop/Cargo.toml";
const DESKTOP_INTERNAL: &[&str] = &["spawn-api"];

/// Resolved graph: package name → direct (normal + build) dependency names.
struct Graph {
    workspace: BTreeSet<String>,
    edges: BTreeMap<String, BTreeSet<String>>,
}

impl Graph {
    fn load() -> Self {
        Self::of("Cargo.toml")
    }

    /// The graph of the manifest at `path`, from the repository's root.
    fn of(path: &str) -> Self {
        let manifest = format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR"));
        let metadata = MetadataCommand::new()
            .manifest_path(manifest)
            .features(CargoOpt::AllFeatures)
            .exec()
            .unwrap();

        let name_of: BTreeMap<&PackageId, String> = metadata
            .packages
            .iter()
            .map(|pkg| (&pkg.id, pkg.name.to_string()))
            .collect();
        let workspace = metadata
            .workspace_members
            .iter()
            .map(|id| name_of[id].clone())
            .collect();

        let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for node in &metadata.resolve.as_ref().unwrap().nodes {
            let shipped: BTreeSet<String> = node
                .deps
                .iter()
                .filter(|dep| {
                    dep.dep_kinds.iter().any(|kind| {
                        matches!(kind.kind, DependencyKind::Normal | DependencyKind::Build)
                    })
                })
                .map(|dep| name_of[&dep.pkg].clone())
                .collect();
            edges
                .entry(name_of[&node.id].clone())
                .or_default()
                .extend(shipped);
        }
        Self { workspace, edges }
    }

    fn direct(&self, krate: &str) -> BTreeSet<String> {
        self.edges.get(krate).cloned().unwrap_or_default()
    }

    fn transitive(&self, krate: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut queue: VecDeque<String> = self.direct(krate).into_iter().collect();
        while let Some(next) = queue.pop_front() {
            if seen.insert(next.clone()) {
                queue.extend(self.direct(&next));
            }
        }
        seen
    }
}

fn fail_on(violations: &[String]) {
    assert!(
        violations.is_empty(),
        "GUARD G1 FAILED:\n  {}",
        violations.join("\n  ")
    );
}

#[test]
fn guard_loads_the_real_graph() {
    // Prevents a vacuous pass if metadata resolution ever returns nothing.
    let graph = Graph::load();
    assert!(graph.direct("spawn-agent").contains("spawn-core"));
    assert!(graph.workspace.contains("spawn-orch-web"));
}

#[test]
fn every_workspace_crate_has_a_rule() {
    let graph = Graph::load();
    let ruled: BTreeSet<&str> = ALLOWED_INTERNAL.iter().map(|(name, _)| *name).collect();
    let violations: Vec<String> = graph
        .workspace
        .iter()
        .filter(|name| !ruled.contains(name.as_str()))
        .map(|name| format!("{name}: workspace crate has no rule in ALLOWED_INTERNAL"))
        .collect();
    fail_on(&violations);
}

#[test]
fn internal_dependencies_follow_the_module_map() {
    let graph = Graph::load();
    let mut violations = Vec::new();
    for (krate, allowed) in ALLOWED_INTERNAL {
        for dep in graph.direct(krate) {
            if graph.workspace.contains(&dep) && !allowed.contains(&dep.as_str()) {
                violations.push(format!("{krate} -> {dep}: not allowed by PLAN.md §4"));
            }
        }
    }
    fail_on(&violations);
}

#[test]
fn node_side_and_cli_crates_exclude_server_and_gui_dependencies() {
    let graph = Graph::load();
    let mut violations = Vec::new();
    for (krate, lists) in FORBIDDEN_TRANSITIVE {
        let tree = graph.transitive(krate);
        for forbidden in lists.iter().flat_map(|list| list.iter()) {
            if tree.contains(*forbidden) {
                violations.push(format!("{krate} pulls in {forbidden} (forbidden)"));
            }
        }
    }
    fail_on(&violations);
}

#[test]
fn restricted_crates_are_only_used_directly_where_allowed() {
    let graph = Graph::load();
    let mut violations = Vec::new();
    for krate in &graph.workspace {
        let direct = graph.direct(krate);
        for (restricted, allowed) in RESTRICTED_DIRECT {
            if direct.contains(*restricted) && !allowed.contains(&krate.as_str()) {
                violations.push(format!(
                    "{krate} depends on {restricted} directly (not allowed)"
                ));
            }
        }
    }
    fail_on(&violations);
}

#[test]
fn the_desktop_app_knows_only_the_https_types() {
    let graph = Graph::of(DESKTOP_MANIFEST);
    assert!(graph.direct("spawn-desktop").contains("gpui"));
    let violations: Vec<String> = graph
        .transitive("spawn-desktop")
        .into_iter()
        .filter(|dep| {
            SERVER_ONLY.contains(&dep.as_str())
                || (dep.starts_with("spawn-") && !DESKTOP_INTERNAL.contains(&dep.as_str()))
        })
        .map(|dep| format!("spawn-desktop pulls in {dep} (forbidden)"))
        .collect();
    fail_on(&violations);
}
