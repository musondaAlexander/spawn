//! End to end in-process (S3 exit criteria): a real agent enrols through the
//! relay into the registry, waits while pending, connects once an admin
//! approves it, and is disconnected and stopped the moment it is revoked.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use spawn_agent::{AgentConfig, Status, Stop, host};
use spawn_core::identity::NodeIdentity;
use spawn_orch_kernel::{Db, EventBus, SystemClock};
use spawn_orch_registry::{
    Approval, IssueApiToken, NewEnrollToken, NodeStatus, Principal, Registry, Role,
};
use spawn_orch_relay::{EnrollToken, Relay, RelayConfig, Sessions};
use spawn_orchestrator::{RegistryDirectory, disconnect_revoked, flush_seen, migrations};
use tokio::sync::{oneshot, watch};

struct Orchestrator {
    _dir: tempfile::TempDir,
    identity: NodeIdentity,
    registry: Registry,
    admin: Principal,
    addr: SocketAddr,
    sessions: Arc<Sessions>,
}

async fn start_orchestrator() -> Orchestrator {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
    db.migrate(migrations()).await.unwrap();
    let events = EventBus::new();
    let registry = Registry::new(db, Arc::new(SystemClock), events.clone());
    let issued = registry
        .issue_api_token(IssueApiToken {
            user: "alex".into(),
            role: Role::Admin,
            scopes: Some(spawn_orch_registry::Scope::ALL.to_vec()),
            ttl: None,
        })
        .await
        .unwrap();
    let admin = registry.authenticate(issued.secret.expose()).await.unwrap();

    let identity = NodeIdentity::generate().unwrap();
    let directory = Arc::new(RegistryDirectory::new(registry.clone()));
    let relay = Relay::bind(
        &identity,
        RelayConfig::new(SocketAddr::from(([127, 0, 0, 1], 0))),
        directory,
    )
    .await
    .unwrap();
    let addr = relay.local_addr().unwrap();
    let sessions = relay.sessions();
    let watcher = Arc::clone(&sessions);
    tokio::spawn(async move { disconnect_revoked(&events, watcher).await });
    tokio::spawn(relay.run(std::future::pending::<()>()));
    Orchestrator {
        _dir: dir,
        identity,
        registry,
        admin,
        addr,
        sessions,
    }
}

async fn eventually(what: &str, mut check: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check().await {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_enrols_waits_for_approval_connects_and_is_revoked() {
    let orch = start_orchestrator().await;
    let token = orch
        .registry
        .create_enroll_token(
            &orch.admin,
            NewEnrollToken {
                ttl: Duration::from_secs(3600),
                prefill: None,
                reason: None,
            },
        )
        .await
        .unwrap();

    let state = tempfile::tempdir().unwrap();
    let mut config = AgentConfig::new(
        orch.identity.public_key(),
        orch.addr.to_string(),
        PathBuf::from("unused"),
    );
    config.relays = spawn_orch_relay::Relays::Disabled;
    config.heartbeat = Duration::from_millis(100);
    config.backoff_min = Duration::from_millis(50);
    config.backoff_max = Duration::from_millis(200);
    config.node_id_file = Some(host::node_id_file(&state.path().join("node.key")));
    config.enroll_token = Some(EnrollToken::new(token.secret.expose().to_owned()));
    let identity = Arc::new(NodeIdentity::generate().unwrap());
    let key = identity.public_key();
    let (status_tx, status) = watch::channel(Status::default());
    let (stop, stopped) = oneshot::channel::<()>();
    let agent = tokio::spawn(spawn_agent::run(
        config.clone(),
        Arc::clone(&identity),
        status_tx,
        async {
            let _ = stopped.await;
        },
    ));

    // Pending: listed for approval with the agent's own fingerprint.
    let mut pending = Vec::new();
    eventually("the node is pending", async || {
        pending = orch.registry.pending_nodes(&orch.admin).await.unwrap();
        !pending.is_empty()
    })
    .await;
    assert_eq!(pending.len(), 1);
    let node_id = pending[0].node_id.clone();
    assert_eq!(pending[0].fingerprint, identity.fingerprint().to_string());
    assert_eq!(pending[0].hostname, host::hostname());
    let saved = config.node_id_file.as_deref().unwrap();
    eventually("the agent saved its node id", async || {
        host::load_node_id(saved).unwrap().map(|id| id.0) == Some(node_id.clone())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(orch.sessions.is_empty(), "a pending node was admitted");

    // Approved: the agent connects under the registry's id and name.
    let node = orch
        .registry
        .approve(
            &orch.admin,
            &node_id,
            Approval {
                display_name: "BUILD 01".into(),
                alias: None,
                owner: None,
                role: None,
                site_id: None,
                device_type: "server".into(),
                purpose: "dev".into(),
                tags: std::collections::BTreeMap::new(),
                reason: "e2e test".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(node.status, NodeStatus::Active);
    eventually("connected after approval", async || {
        orch.sessions.get(&key).is_some() && status.borrow().connected
    })
    .await;
    assert_eq!(orch.sessions.get(&key).unwrap().node_id.0, node_id);
    assert_eq!(status.borrow().display_name.as_deref(), Some("BUILD 01"));

    eventually("heartbeat received", async || {
        orch.sessions.get(&key).is_some_and(|s| s.health.is_some())
    })
    .await;
    flush_seen(&orch.registry, &orch.sessions).await;
    let node = orch.registry.node(&orch.admin, &node_id).await.unwrap();
    assert!(node.last_seen.is_some());
    assert_eq!(
        node.tags.get("os").map(String::as_str),
        Some(std::env::consts::OS)
    );

    // Revoked: disconnected at once, and the agent stops for good.
    orch.registry
        .revoke(&orch.admin, &node_id, "e2e test")
        .await
        .unwrap();
    let stopped = tokio::time::timeout(Duration::from_secs(10), agent)
        .await
        .expect("agent kept running after revocation")
        .unwrap()
        .unwrap();
    assert_eq!(stopped, Stop::Revoked);
    drop(stop);
    eventually("session removed", async || orch.sessions.is_empty()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prefilled_token_makes_the_node_active_at_once() {
    let orch = start_orchestrator().await;
    let token = orch
        .registry
        .create_enroll_token(
            &orch.admin,
            NewEnrollToken {
                ttl: Duration::from_secs(3600),
                prefill: Some(spawn_orch_registry::Prefill {
                    display_name: "FRONT DESK LAPTOP".into(),
                    device_type: "laptop".into(),
                    purpose: "support".into(),
                    ..spawn_orch_registry::Prefill::default()
                }),
                reason: None,
            },
        )
        .await
        .unwrap();

    let mut config = AgentConfig::new(
        orch.identity.public_key(),
        orch.addr.to_string(),
        PathBuf::from("unused"),
    );
    config.relays = spawn_orch_relay::Relays::Disabled;
    config.backoff_min = Duration::from_millis(50);
    config.backoff_max = Duration::from_millis(200);
    config.enroll_token = Some(EnrollToken::new(token.secret.expose().to_owned()));
    let identity = Arc::new(NodeIdentity::generate().unwrap());
    let key = identity.public_key();
    let (status_tx, status) = watch::channel(Status::default());
    let (stop, stopped) = oneshot::channel::<()>();
    let agent = tokio::spawn(spawn_agent::run(config, identity, status_tx, async {
        let _ = stopped.await;
    }));

    eventually("connected without approval", async || {
        orch.sessions.get(&key).is_some() && status.borrow().connected
    })
    .await;
    assert_eq!(
        status.borrow().display_name.as_deref(),
        Some("FRONT DESK LAPTOP")
    );
    assert!(
        orch.registry
            .pending_nodes(&orch.admin)
            .await
            .unwrap()
            .is_empty()
    );
    let _ = stop.send(());
    assert_eq!(agent.await.unwrap().unwrap(), Stop::Shutdown);
}
