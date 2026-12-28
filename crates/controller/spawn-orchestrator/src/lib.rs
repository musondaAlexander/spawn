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
pub mod updates;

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
    Admission, Denied, EnrollDenied, EnrollInfo, EnrolledNode, FromTickets, HelloInfo, JoiningNode,
    NodeDirectory, NodeId, PublicKeyBytes, Sessions, SignInCode, Standing, Ticket, TicketMessage,
    TicketProblem, TicketStatus, ToTickets,
};
use spawn_orch_tickets::{Status, TicketError, Tickets};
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
        spawn_orch_tickets::migrator(),
        spawn_orch_assistant::migrator(),
    ]
}

/// The relay's [`NodeDirectory`], answered by the registry.
pub struct RegistryDirectory {
    registry: Registry,
    /// The dashboard approved controllers sign in to (server edition); set
    /// once it exists, which is after the relay.
    dashboard: OnceLock<Dashboard>,
    tickets: Option<Tickets>,
}

impl RegistryDirectory {
    /// Wraps the registry.
    #[must_use]
    pub fn new(registry: Registry) -> Self {
        Self {
            registry,
            dashboard: OnceLock::new(),
            tickets: None,
        }
    }

    /// Takes requests for help from connected computers.
    #[must_use]
    pub fn with_tickets(mut self, tickets: Tickets) -> Self {
        self.tickets = Some(tickets);
        self
    }

    /// A computer's tickets as its person sees them.
    async fn tickets_of(&self, tickets: &Tickets, node: &str) -> Result<Vec<Ticket>, TicketError> {
        let mut out = Vec::new();
        for (ticket, written) in tickets.of_node(node).await? {
            let mut messages = Vec::new();
            for message in written {
                messages.push(TicketMessage {
                    from: match &message.user_id {
                        Some(user) => Some(self.helper(user).await),
                        None => None,
                    },
                    text: message.text,
                    at: message.at.0,
                });
            }
            out.push(Ticket {
                number: u32::try_from(ticket.number).unwrap_or(0),
                status: match ticket.status {
                    Status::Open => TicketStatus::Open,
                    Status::InProgress => TicketStatus::InProgress,
                    Status::Closed => TicketStatus::Closed,
                },
                taken_by: match &ticket.taken_by {
                    Some(user) => Some(self.helper(user).await),
                    None => None,
                },
                messages,
            });
        }
        Ok(out)
    }

    async fn helper(&self, user_id: &str) -> String {
        let name = self.registry.helper_name(user_id).await;
        name.ok().flatten().unwrap_or_else(|| "Support".to_owned())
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

    async fn ticket(&self, node: NodeId, asked: ToTickets) -> FromTickets {
        let Some(tickets) = &self.tickets else {
            return FromTickets::Refused(TicketProblem::Unavailable);
        };
        let done = match asked {
            ToTickets::List => Ok(()),
            ToTickets::Say { text } => tickets.say(&node.0, &text).await,
            // Closed in the meantime: it is solved either way.
            ToTickets::Solved => match tickets.solved(&node.0).await {
                Err(TicketError::Closed) => Ok(()),
                done => done,
            },
        };
        let now = match done {
            Ok(()) => self.tickets_of(tickets, &node.0).await,
            Err(err) => Err(err),
        };
        match now {
            Ok(now) => FromTickets::Tickets(now),
            Err(TicketError::Text) => FromTickets::Refused(TicketProblem::Text),
            Err(TicketError::TooMany) => FromTickets::Refused(TicketProblem::TooMany),
            Err(err) => {
                tracing::error!(%node, %err, "a request for help was not taken");
                FromTickets::Refused(TicketProblem::Unavailable)
            }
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
