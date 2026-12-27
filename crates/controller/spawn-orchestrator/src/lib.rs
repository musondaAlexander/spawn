//! `spawn-orchestrator` library: the glue between modules, so integration
//! tests can run the real wiring in-process. `main.rs` adds the process
//! concerns (flags, signals, serving). No behaviour of its own lives here:
//! only adapters between module interfaces.

pub mod admin;
pub mod claude;
pub mod dashboard;
pub mod https;
pub mod server;
pub mod setup;
pub mod tunnel;

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use spawn_orch_kernel::{EventBus, Migrator, Timestamp};
use spawn_orch_registry::{
    Adoption, Connect, ControllerStatus, EnrollRefused, Enrolment, JoinRefused, NodeStatus,
    Refusal, Registry, Secret,
};
use spawn_orch_relay::{
    Admission, Denied, EnrollDenied, EnrollInfo, EnrolledNode, HelloInfo, JoiningNode,
    NodeDirectory, NodeId, PublicKeyBytes, Sessions, SignInCode, Standing,
};
use spawn_orch_web::Dashboard;
use tokio::sync::broadcast::error::RecvError;

/// How often connected nodes' `last_seen` is copied into the registry.
pub const SEEN_FLUSH_INTERVAL: Duration = Duration::from_secs(30);

/// Every module's migrations. Each module owns its tables (PLAN.md §4).
#[must_use]
pub fn migrations() -> Vec<Migrator> {
    vec![
        spawn_orch_audit::migrator(),
        spawn_orch_registry::migrator(),
        spawn_orch_scheduler::migrator(),
    ]
}

/// The relay's [`NodeDirectory`], answered by the registry.
pub struct RegistryDirectory {
    registry: Registry,
    /// The dashboard approved controllers sign in to (server edition); set
    /// once it exists, which is after the relay.
    dashboard: OnceLock<Dashboard>,
}

impl RegistryDirectory {
    /// Wraps the registry.
    #[must_use]
    pub fn new(registry: Registry) -> Self {
        Self {
            registry,
            dashboard: OnceLock::new(),
        }
    }

    /// Lets approved controllers sign in to `dashboard`.
    pub fn serve_controllers(&self, dashboard: Dashboard) {
        let _ = self.dashboard.set(dashboard);
    }
}

fn standing(status: ControllerStatus) -> Standing {
    match status {
        ControllerStatus::Pending => Standing::Waiting,
        ControllerStatus::Active => Standing::Approved,
        ControllerStatus::Removed => Standing::Removed,
    }
}

impl NodeDirectory for RegistryDirectory {
    async fn admit(&self, key: PublicKeyBytes, hello: HelloInfo) -> Result<Admission, Denied> {
        let connect = Connect {
            hw_fp: hello.hw_fp.0,
            os: hello.os.as_str().to_owned(),
            arch: hello.arch.as_str().to_owned(),
            agent_ver: hello.agent_ver,
        };
        match self.registry.admit(&key.0, &connect).await {
            Ok(admitted) => Ok(Admission {
                node_id: NodeId::from(admitted.node_id),
                display_name: admitted.display_name,
            }),
            Err(Refusal::NotEnrolled) => Err(Denied::NotEnrolled),
            Err(Refusal::Revoked) => Err(Denied::Revoked),
            Err(Refusal::Unavailable) => Err(Denied::Unavailable),
        }
    }

    async fn enroll(
        &self,
        key: PublicKeyBytes,
        request: EnrollInfo,
    ) -> Result<EnrolledNode, EnrollDenied> {
        let enrolment = Enrolment {
            token: Secret::new(request.token.expose().to_owned()),
            public_key: key.0,
            hw_fp: request.hw_fp.0,
            hostname: request.hostname,
            os: request.os.as_str().to_owned(),
            arch: request.arch.as_str().to_owned(),
            agent_ver: request.agent_ver,
        };
        match self.registry.enroll(enrolment).await {
            Ok(enrolled) => Ok(EnrolledNode {
                node_id: NodeId::from(enrolled.node_id),
                display_name: enrolled.display_name,
                pending: enrolled.status == NodeStatus::Pending,
            }),
            Err(EnrollRefused::Unavailable) => Err(EnrollDenied::Unavailable),
            Err(EnrollRefused::Token | EnrollRefused::KeyInUse | EnrollRefused::Invalid) => {
                Err(EnrollDenied::Refused)
            }
        }
    }

    async fn join_node(
        &self,
        key: PublicKeyBytes,
        node: JoiningNode,
    ) -> Result<NodeId, EnrollDenied> {
        let computer = Adoption {
            public_key: key.0,
            hw_fp: node.hw_fp.0,
            hostname: node.hostname,
            os: node.os.as_str().to_owned(),
            arch: node.arch.as_str().to_owned(),
            agent_ver: node.agent_ver,
        };
        match self.registry.join_node(computer).await {
            Ok(node_id) => Ok(NodeId::from(node_id)),
            Err(JoinRefused::Refused) => Err(EnrollDenied::Refused),
            Err(JoinRefused::Unavailable) => Err(EnrollDenied::Unavailable),
        }
    }

    async fn controller(&self, key: PublicKeyBytes) -> Standing {
        match self.registry.controller_status(&key.0).await {
            Ok(status) => status.map_or(Standing::Unknown, standing),
            Err(err) => {
                tracing::error!(%err, "cannot look a controller up");
                Standing::Unavailable
            }
        }
    }

    async fn join_controller(&self, key: PublicKeyBytes, who: String, machine: String) -> Standing {
        match self.registry.join_controller(&key.0, &who, &machine).await {
            Ok(status) => standing(status),
            Err(JoinRefused::Refused) => Standing::Removed,
            Err(JoinRefused::Unavailable) => Standing::Unavailable,
        }
    }

    async fn sign_in(&self, key: PublicKeyBytes) -> Option<SignInCode> {
        let dashboard = self.dashboard.get()?;
        let principal = self
            .registry
            .controller_principal(&key.0)
            .await
            .inspect_err(|err| tracing::warn!(%err, "a controller cannot sign in"))
            .ok()?;
        dashboard.sign_in_code(principal).map(SignInCode::new)
    }
}

/// Copies connected nodes' `last_seen` into the registry once.
pub async fn flush_seen(registry: &Registry, sessions: &Sessions) {
    let seen: Vec<(String, Timestamp)> = sessions
        .snapshot()
        .into_iter()
        .map(|session| {
            (
                session.node_id.0,
                Timestamp::from_system_time(session.last_seen),
            )
        })
        .collect();
    if let Err(err) = registry.record_seen(&seen).await {
        tracing::warn!(%err, "cannot record last_seen");
    }
}

/// Runs [`flush_seen`] every `every`, forever.
pub async fn keep_seen_fresh(registry: Registry, sessions: Arc<Sessions>, every: Duration) {
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    loop {
        tick.tick().await;
        flush_seen(&registry, &sessions).await;
    }
}

/// Disconnects nodes the moment they are revoked. Subscribe before the
/// relay starts. If events were missed, every node is made to reconnect, so
/// the registry checks each one again.
pub async fn disconnect_revoked(events: &EventBus, sessions: Arc<Sessions>) {
    let mut events = events.subscribe();
    loop {
        match events.recv().await {
            Ok(event) if event.kind == "node.revoked" => {
                if sessions.revoke(&NodeId::from(event.subject.as_str())) {
                    tracing::info!(node = %event.subject, "revoked node disconnected");
                }
            }
            Ok(_) => {}
            Err(RecvError::Lagged(missed)) => {
                tracing::warn!(missed, "missed domain events; re-admitting every node");
                sessions.readmit_all();
            }
            Err(RecvError::Closed) => return,
        }
    }
}
