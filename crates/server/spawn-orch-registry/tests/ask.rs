//! Connecting by code: who may ask, what is recorded, and what joins.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{sync::Arc, time::Duration};

use spawn_orch_kernel::{Db, EventBus, SystemClock};
use spawn_orch_registry::{
    Adoption, Connect, Enrolment, IssueApiToken, NewInstallerToken, NodeStatus, Principal,
    Registry, RegistryError, Role, Scope, Secret, connect_code,
};

struct World {
    _dir: tempfile::TempDir,
    db: Db,
    registry: Registry,
    admin: Principal,
}

impl World {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
        db.migrate(vec![
            spawn_orch_audit::migrator(),
            spawn_orch_registry::migrator(),
        ])
        .await
        .unwrap();
        let registry = Registry::new(db.clone(), Arc::new(SystemClock), EventBus::new());
        let admin = principal(&registry, "alex", Role::Admin, Scope::ALL.to_vec()).await;
        Self {
            _dir: dir,
            db,
            registry,
            admin,
        }
    }

    async fn audit(&self) -> Vec<(String, String, Option<String>)> {
        sqlx::query_as("SELECT action, subject, reason FROM audit ORDER BY rowid DESC LIMIT 5")
            .fetch_all(self.db.reader())
            .await
            .unwrap()
    }

    async fn count(&self, table: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
            .fetch_one(self.db.reader())
            .await
            .unwrap()
    }
}

async fn principal(registry: &Registry, user: &str, role: Role, scopes: Vec<Scope>) -> Principal {
    let issued = registry
        .issue_api_token(IssueApiToken {
            user: user.into(),
            role,
            scopes: Some(scopes),
            ttl: None,
        })
        .await
        .unwrap();
    registry.authenticate(issued.secret.expose()).await.unwrap()
}

fn computer(key: u8) -> Adoption {
    Adoption {
        public_key: [key; 32],
        hw_fp: [9; 32],
        hostname: "DESKTOP-1".into(),
        os: "windows".into(),
        arch: "x86_64".into(),
        agent_ver: "0.1.0".into(),
    }
}

#[tokio::test]
async fn an_accepted_computer_joins_active_and_is_audited() {
    let world = World::new().await;
    let code = connect_code(&[7; 32]);
    world
        .registry
        .record_ask(&world.admin, &code)
        .await
        .unwrap();
    let digits = code.replace(' ', "");
    assert_eq!(
        world.audit().await[0],
        ("node.ask".into(), digits, None),
        "asking is on record before anything else happens"
    );

    let node = world
        .registry
        .adopt(&world.admin, computer(7))
        .await
        .unwrap();
    assert_eq!(node.status, NodeStatus::Active);
    assert_eq!(node.display_name, "DESKTOP-1");
    assert_eq!(node.connect_code, code);
    assert!(node.device_type.is_some() && node.purpose.is_some());
    assert_eq!(node.tags["os"], "windows");
    let (action, subject, reason) = world.audit().await[0].clone();
    assert_eq!(
        (action.as_str(), subject),
        ("node.accepted", node.node_id.clone())
    );
    assert!(reason.unwrap().contains("person at the computer"));

    // Its key is admitted as any other node's, and can be dialled.
    let connect = Connect {
        hw_fp: [9; 32],
        os: "windows".into(),
        arch: "x86_64".into(),
        agent_ver: "0.1.0".into(),
    };
    let admitted = world.registry.admit(&[7; 32], &connect).await.unwrap();
    assert_eq!(admitted.node_id, node.node_id);
    assert_eq!(
        world
            .registry
            .node_key(&world.admin, &node.node_id)
            .await
            .unwrap(),
        [7; 32]
    );

    // Accepting again keeps the node and what was entered for it.
    let again = world
        .registry
        .adopt(&world.admin, computer(7))
        .await
        .unwrap();
    assert_eq!(
        again,
        world
            .registry
            .node(&world.admin, &node.node_id)
            .await
            .unwrap()
    );
    assert_eq!(world.count("nodes").await, 1);
    // A second computer of the same name gets its own alias.
    let twin = world
        .registry
        .adopt(&world.admin, computer(8))
        .await
        .unwrap();
    assert_ne!(twin.alias, node.alias);
}

#[tokio::test]
async fn a_waiting_computer_becomes_active_and_a_removed_one_stays_removed() {
    let world = World::new().await;
    let token = world
        .registry
        .create_installer_token(
            &world.admin,
            NewInstallerToken {
                ttl: Duration::from_secs(3600),
                max_uses: 5,
                reason: None,
            },
        )
        .await
        .unwrap();
    let details = computer(5);
    let enrolled = world
        .registry
        .enroll(Enrolment {
            token: Secret::new(token.secret.expose().to_owned()),
            public_key: details.public_key,
            hw_fp: details.hw_fp,
            hostname: details.hostname.clone(),
            os: details.os.clone(),
            arch: details.arch.clone(),
            agent_ver: details.agent_ver.clone(),
        })
        .await
        .unwrap();
    assert_eq!(enrolled.status, NodeStatus::Pending);
    let node = world
        .registry
        .adopt(&world.admin, details.clone())
        .await
        .unwrap();
    assert_eq!(node.node_id, enrolled.node_id);
    assert_eq!(node.status, NodeStatus::Active);

    world
        .registry
        .revoke(&world.admin, &node.node_id, "lost")
        .await
        .unwrap();
    let before = world.count("audit").await;
    assert!(matches!(
        world.registry.adopt(&world.admin, details).await,
        Err(RegistryError::InvalidTransition(_))
    ));
    let node = world
        .registry
        .node(&world.admin, &node.node_id)
        .await
        .unwrap();
    assert_eq!(node.status, NodeStatus::Revoked);
    assert_eq!(world.count("audit").await, before);
}

/// Every forbidden case is refused and leaves nothing behind.
#[tokio::test]
async fn asking_and_adding_need_the_approve_permission() {
    let world = World::new().await;
    let others: Vec<Scope> = Scope::ALL
        .iter()
        .copied()
        .filter(|scope| *scope != Scope::NodeApprove)
        .collect();
    let limited = principal(&world.registry, "sam", Role::Admin, others).await;
    let technician = principal(
        &world.registry,
        "kim",
        Role::Technician,
        Role::Technician.default_scopes(),
    )
    .await;
    let node = world
        .registry
        .adopt(&world.admin, computer(1))
        .await
        .unwrap();
    let (nodes, audit) = (world.count("nodes").await, world.count("audit").await);
    for by in [&limited, &technician] {
        let registry = &world.registry;
        assert!(matches!(
            registry.record_ask(by, "813 542 116").await,
            Err(RegistryError::Forbidden(Scope::NodeApprove))
        ));
        assert!(matches!(
            registry.adopt(by, computer(2)).await,
            Err(RegistryError::Forbidden(Scope::NodeApprove))
        ));
        assert!(matches!(
            registry.node_key(by, &node.node_id).await,
            Err(RegistryError::Forbidden(Scope::NodeApprove))
        ));
    }
    assert_eq!(world.count("nodes").await, nodes);
    assert_eq!(world.count("audit").await, audit);
}

#[tokio::test]
async fn unusable_codes_and_details_are_refused() {
    let world = World::new().await;
    for code in ["", "12345678", "1234567890", "12345678x"] {
        assert!(matches!(
            world.registry.record_ask(&world.admin, code).await,
            Err(RegistryError::Validation(_))
        ));
    }
    let mut bad = computer(3);
    bad.hostname = "evil\nname".into();
    assert!(matches!(
        world.registry.adopt(&world.admin, bad).await,
        Err(RegistryError::Validation(_))
    ));
    assert_eq!(world.count("nodes").await, 0);
}

#[tokio::test]
async fn a_computer_can_be_renamed_by_those_who_may_approve() {
    let world = World::new().await;
    let node = world
        .registry
        .adopt(&world.admin, computer(7))
        .await
        .unwrap();
    let id = node.node_id.as_str();
    let renamed = world
        .registry
        .rename(&world.admin, id, "Grace's laptop", Some("Grace"), "known")
        .await
        .unwrap();
    assert_eq!(renamed.display_name, "Grace's laptop");
    assert_eq!(renamed.owner.as_deref(), Some("Grace"));
    assert_ne!(renamed.alias, node.alias);
    assert_eq!(renamed.hostname, "DESKTOP-1", "its own name stays");
    assert_eq!(world.audit().await[0].0, "node.rename");

    // Connecting again or accepting again keeps the name.
    let again = world
        .registry
        .adopt(&world.admin, computer(7))
        .await
        .unwrap();
    assert_eq!(again.display_name, "Grace's laptop");

    let scopes = Role::Technician.default_scopes();
    let tech = principal(&world.registry, "claude", Role::Technician, scopes).await;
    assert!(matches!(
        world.registry.rename(&tech, id, "X", None, "r").await,
        Err(RegistryError::Forbidden(Scope::NodeApprove))
    ));
    world
        .registry
        .revoke(&world.admin, id, "gone")
        .await
        .unwrap();
    assert!(matches!(
        world
            .registry
            .rename(&world.admin, id, "X", None, "r")
            .await,
        Err(RegistryError::Conflict(_))
    ));
}
