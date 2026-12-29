//! Orchestrator relay module: node QUIC sessions (SPAWN.md §3, §6).
//!
//! Every node keeps one outbound connection. The agent opens a bidirectional
//! **control stream** and sends its first message:
//!
//! - `Hello`: the relay negotiates the protocol version and asks the
//!   [`NodeDirectory`] whether the key may connect. Admitted nodes get
//!   `Welcome` and then send heartbeats on that stream. Jobs get their own
//!   streams from S4. Otherwise the connection is closed with `NOT_ENROLLED`,
//!   `REVOKED` or `UNAVAILABLE`.
//! - `Enroll`: a new node presents a one-time token (rate-limited per source
//!   IP). The directory creates the node, the relay answers `Enrolled` and
//!   closes, and the agent reconnects with `Hello`. Refusals close with
//!   `ENROLL_REFUSED`.
//!
//! In the other direction, [`Caller`] asks the person at a computer for
//! access by its connect code; accepted computers then connect as above.
//!
//! In the server edition, computers and controllers may also join by the
//! server's number ([`joins`]). [`Uplink`] is the controller's end of that.
//!
//! The relay never decides who a node is: the [`NodeDirectory`] does (the
//! registry, wired in by the orchestrator binary).

mod ask;
mod files;
mod jobs;
mod joins;
mod screens;
mod sessions;
mod tickets;
mod uplink;

use std::{
    net::{IpAddr, SocketAddr},
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use governor::{
    Quota, RateLimiter,
    clock::DefaultClock,
    state::{InMemoryState, NotKeyed, keyed::HashMapStateStore},
};
use spawn_core::{
    codes::CodeBeacon,
    identity::{Fingerprint, NodeIdentity},
    net::{
        self, Accepts, Connection, Endpoint, IncomingAddr, NetConfig, NetError, SendStream, VarInt,
    },
};
use spawn_proto::{NodeToServer, ServerToNode, close, negotiate, read_frame, write_frame};
use tokio::{sync::mpsc, time::timeout};

use joins::Joining;

pub use ask::{Accepted, AskError, AskProgress, Caller, Introduction};
pub use files::{Fetching, FilesError, Listing, Sending};
pub use jobs::{ExecRequest, JobError, JobEvent, JobHandle};
pub use joins::{JoiningNode, Standing, Tunnel};
pub use screens::ScreenLine;
pub use sessions::{SessionInfo, Sessions};
pub use spawn_core::{
    codes::{CodeDirectory, FindError, server_digits},
    identity::server_number,
    net::Relays,
};
/// Protocol types that appear in the relay's interfaces.
pub use spawn_proto::files::{Entry, FilesProblem, Folder};
pub use spawn_proto::screen::{Button, FromScreen, Input, ScreenProblem, ToScreen};
pub use spawn_proto::{
    Arch, Digest, EnrollToken, FromTickets, HealthSummary, NodeId, Os, OutputStream,
    PublicKeyBytes, Shell, SignInCode, Ticket, TicketMessage, TicketProblem, TicketStatus,
    ToTickets,
};
pub use uplink::{Uplink, UplinkError, UplinkStage, UplinkView};

/// What an agent reported in `Hello`.
#[derive(Debug, Clone)]
pub struct HelloInfo {
    /// The node id the agent believes it has (informational; the key decides).
    pub claimed_node_id: NodeId,
    /// Agent version.
    pub agent_ver: String,
    /// Operating system.
    pub os: Os,
    /// CPU architecture.
    pub arch: Arch,
    /// Hardware fingerprint (all zeros if unknown).
    pub hw_fp: Digest,
}

/// What an agent sent in `Enroll`.
#[derive(Debug, Clone)]
pub struct EnrollInfo {
    /// One-time token (redacted in `Debug`).
    pub token: EnrollToken,
    /// Agent version.
    pub agent_ver: String,
    /// Operating system.
    pub os: Os,
    /// CPU architecture.
    pub arch: Arch,
    /// Hardware fingerprint (all zeros if unknown).
    pub hw_fp: Digest,
    /// Host name.
    pub hostname: String,
}

/// An admitted node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admission {
    /// The registry's node id.
    pub node_id: NodeId,
    /// Display name for `Welcome`.
    pub display_name: String,
}

/// Why a key may not connect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// Unknown key, or still waiting for approval.
    NotEnrolled,
    /// Denied or revoked; the agent must stop.
    Revoked,
    /// The directory cannot answer right now.
    Unavailable,
}

/// A newly enrolled node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrolledNode {
    /// The new node id.
    pub node_id: NodeId,
    /// Display name.
    pub display_name: String,
    /// `true` until an admin approves it.
    pub pending: bool,
}

/// Why an enrolment did not happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnrollDenied {
    /// Bad, expired or used token, or the key is already enrolled.
    Refused,
    /// The directory cannot answer right now.
    Unavailable,
}

/// Who may connect and enrol. Implemented by the orchestrator over the
/// registry; the relay depends only on this interface (PLAN.md §4).
pub trait NodeDirectory: Send + Sync + 'static {
    /// Decides whether `key` may use the node channel.
    fn admit(
        &self,
        key: PublicKeyBytes,
        hello: HelloInfo,
    ) -> impl Future<Output = Result<Admission, Denied>> + Send;

    /// Enrols `key` with a one-time token.
    fn enroll(
        &self,
        key: PublicKeyBytes,
        request: EnrollInfo,
    ) -> impl Future<Output = Result<EnrolledNode, EnrollDenied>> + Send;

    /// Registers a computer that joined by the server's number; it still
    /// has to be approved. The default lets nobody join, as do the three
    /// below.
    fn join_node(
        &self,
        _key: PublicKeyBytes,
        _node: JoiningNode,
    ) -> impl Future<Output = Result<NodeId, EnrollDenied>> + Send {
        std::future::ready(Err(EnrollDenied::Refused))
    }

    /// A connected node asks about its tickets.
    fn ticket(&self, _node: NodeId, _asked: ToTickets) -> impl Future<Output = FromTickets> + Send {
        std::future::ready(FromTickets::Refused(TicketProblem::Unavailable))
    }

    /// What is thought of the controller with this key.
    fn controller(&self, _key: PublicKeyBytes) -> impl Future<Output = Standing> + Send {
        std::future::ready(Standing::Removed)
    }

    /// Registers a controller that joined by the server's number.
    fn join_controller(
        &self,
        _key: PublicKeyBytes,
        _who: String,
        _machine: String,
    ) -> impl Future<Output = Standing> + Send {
        std::future::ready(Standing::Removed)
    }

    /// A one-time code that signs the controller in to the dashboard.
    fn sign_in(&self, _key: PublicKeyBytes) -> impl Future<Output = Option<SignInCode>> + Send {
        std::future::ready(None)
    }
}

/// What enrolment attempts are counted by: the source IP of a direct
/// connection, or the key of one that arrives through a relay (where there
/// is no meaningful IP).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RateKey {
    Ip(IpAddr),
    Key(PublicKeyBytes),
}

type EnrollLimiter = RateLimiter<RateKey, HashMapStateStore<RateKey>, DefaultClock>;
type GlobalLimiter = RateLimiter<NotKeyed, InMemoryState, DefaultClock>;

/// Where a connection came from, for logs and rate limits.
#[derive(Debug, Clone)]
enum Remote {
    Ip(SocketAddr),
    Relay(String),
}

impl Remote {
    fn of(addr: &IncomingAddr) -> Self {
        match addr {
            IncomingAddr::Ip(addr) => Self::Ip(*addr),
            IncomingAddr::Relay { url, .. } => Self::Relay(url.to_string()),
            _ => Self::Relay("custom transport".to_owned()),
        }
    }
}

impl std::fmt::Display for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ip(addr) => write!(f, "{addr}"),
            Self::Relay(url) => write!(f, "relay {url}"),
        }
    }
}

/// Relay settings.
#[derive(Debug, Clone)]
pub struct RelayConfig {
    /// UDP address to listen on (direct connections; relayed ones arrive
    /// through the endpoint's relay link).
    pub listen: SocketAddr,
    /// Relay servers. [`RelayConfig::new`] leaves relays off; the control
    /// service sets them from `control.conf`.
    pub relays: Relays,
    /// Where [`Caller`] looks up computers by code.
    pub codes: CodeDirectory,
    /// Direct address hints for computers that dial back after a call.
    pub addresses: Vec<String>,
    /// Server edition: this server's name, as whoever joins it sees it.
    /// `None` on a controller, which nobody can join.
    pub server: Option<String>,
    /// Time allowed for a new connection to open its control stream and send `Hello`.
    pub hello_timeout: Duration,
    /// Enrolment attempts allowed per source IP in a burst.
    pub enroll_burst: NonZeroU32,
    /// One more enrolment attempt per source IP is allowed after this long.
    pub enroll_replenish: Duration,
    /// Enrolment attempts allowed in a burst from everywhere together
    /// (anyone can make new keys, so per-key limits alone are not enough).
    pub enroll_global_burst: NonZeroU32,
    /// One more enrolment attempt overall is allowed after this long.
    pub enroll_global_replenish: Duration,
}

impl RelayConfig {
    /// Defaults for `listen`: no relays, a 10 s hello timeout, at most 5
    /// enrolment attempts per source, then one every 12 s, and 30 overall,
    /// then one every 2 s.
    #[must_use]
    pub fn new(listen: SocketAddr) -> Self {
        Self {
            listen,
            relays: Relays::Disabled,
            codes: CodeDirectory::Off,
            addresses: Vec::new(),
            server: None,
            hello_timeout: Duration::from_secs(10),
            enroll_burst: NonZeroU32::new(5).unwrap_or(NonZeroU32::MIN),
            enroll_replenish: Duration::from_secs(12),
            enroll_global_burst: NonZeroU32::new(30).unwrap_or(NonZeroU32::MIN),
            enroll_global_replenish: Duration::from_secs(2),
        }
    }
}

/// Relay start-up errors.
#[derive(Debug, thiserror::Error)]
pub enum RelayError {
    /// The network endpoint could not start.
    #[error(transparent)]
    Net(#[from] NetError),
    /// The enrolment rate limit is zero.
    #[error("invalid enrolment rate limit")]
    RateLimit,
}

/// How often idle per-IP rate-limit state is dropped.
const LIMITER_UPKEEP: Duration = Duration::from_secs(60);
/// How long the relay waits for an enrolled agent to hang up.
const ENROLLED_LINGER: Duration = Duration::from_secs(5);

/// A bound relay. Call [`Relay::run`] to accept connections.
pub struct Relay<D> {
    endpoint: Endpoint,
    sessions: Arc<Sessions>,
    directory: Arc<D>,
    limiter: Arc<EnrollLimiter>,
    global: Arc<GlobalLimiter>,
    number: String,
    config: RelayConfig,
    accepting: Arc<AtomicBool>,
    /// Keeps the server's number findable.
    _beacon: Option<CodeBeacon>,
    tunnels: mpsc::Sender<Tunnel>,
    tunnelled: Option<mpsc::Receiver<Tunnel>>,
}

/// Tunnelled connections waiting for the HTTP server to pick them up.
const TUNNEL_QUEUE: usize = 64;

/// Per-connection context shared by the accept loop.
struct Context<D> {
    sessions: Arc<Sessions>,
    directory: Arc<D>,
    limiter: Arc<EnrollLimiter>,
    global: Arc<GlobalLimiter>,
    hello_timeout: Duration,
    remote: Remote,
}

impl<D> Context<D> {
    /// Counts an attempt to become known here against the limits.
    fn may_enrol(&self, key: PublicKeyBytes) -> bool {
        let source = match &self.remote {
            Remote::Ip(addr) => RateKey::Ip(addr.ip()),
            Remote::Relay(_) => RateKey::Key(key),
        };
        self.global.check().is_ok() && self.limiter.check_key(&source).is_ok()
    }
}

impl<D: NodeDirectory> Relay<D> {
    /// Starts the iroh endpoint with the control key. Must be called inside
    /// a Tokio runtime.
    ///
    /// # Errors
    /// [`RelayError`] if the rate limits or the endpoint fail.
    pub async fn bind(
        identity: &NodeIdentity,
        config: RelayConfig,
        directory: Arc<D>,
    ) -> Result<Self, RelayError> {
        let quota = Quota::with_period(config.enroll_replenish)
            .ok_or(RelayError::RateLimit)?
            .allow_burst(config.enroll_burst);
        let global = Quota::with_period(config.enroll_global_replenish)
            .ok_or(RelayError::RateLimit)?
            .allow_burst(config.enroll_global_burst);
        let endpoint = net::endpoint(
            identity,
            &NetConfig {
                relays: config.relays.clone(),
                bind: Some(config.listen),
                accept: if config.server.is_some() {
                    Accepts::NodesAndJoins
                } else {
                    Accepts::Nodes
                },
            },
        )
        .await?;
        let beacon = if config.server.is_some() {
            CodeBeacon::start_server(&endpoint, &identity.public_key(), &config.codes)?
        } else {
            None
        };
        let (tunnels, tunnelled) = mpsc::channel(TUNNEL_QUEUE);
        Ok(Self {
            _beacon: beacon,
            tunnels,
            tunnelled: Some(tunnelled),
            endpoint,
            sessions: Arc::new(Sessions::default()),
            directory,
            limiter: Arc::new(RateLimiter::hashmap(quota)),
            global: Arc::new(RateLimiter::direct(global)),
            number: ask::number_of(&identity.public_key()),
            config,
            accepting: Arc::new(AtomicBool::new(true)),
        })
    }

    /// The bound IPv4 address (useful when listening on port 0).
    ///
    /// # Errors
    /// If no socket is bound.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        let sockets = self.endpoint.bound_sockets();
        sockets
            .iter()
            .find(|addr| addr.is_ipv4())
            .or_else(|| sockets.first())
            .copied()
            .ok_or_else(|| std::io::Error::other("no socket bound"))
    }

    /// Live session table.
    #[must_use]
    pub fn sessions(&self) -> Arc<Sessions> {
        Arc::clone(&self.sessions)
    }

    /// Calls computers by their connect code.
    #[must_use]
    pub fn caller(&self) -> Caller {
        Caller {
            endpoint: self.endpoint.clone(),
            directory: self.config.codes.clone(),
            relay: self.config.relays.hint(),
            addresses: self.config.addresses.clone(),
            number: self.number.clone(),
        }
    }

    /// The link to a server this controller may join, remembered in `file`.
    /// `machine` is this controller's name.
    #[must_use]
    pub fn uplink(&self, machine: String, file: std::path::PathBuf) -> Uplink {
        Uplink::new(
            self.endpoint.clone(),
            self.config.codes.clone(),
            machine,
            file,
        )
    }

    /// Approved controllers' connections to the dashboard (server edition).
    /// There is one receiver: later calls return `None`.
    pub fn tunnels(&mut self) -> Option<mpsc::Receiver<Tunnel>> {
        self.tunnelled.take()
    }

    /// `true` while the relay accepts connections (for `/readyz`).
    #[must_use]
    pub fn accepting(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.accepting)
    }

    /// Accepts connections until `shutdown` resolves, then closes every
    /// connection with [`close::SHUTDOWN`] and waits for them to drain.
    pub async fn run(self, shutdown: impl Future<Output = ()>) {
        tokio::pin!(shutdown);
        let mut upkeep = tokio::time::interval(LIMITER_UPKEEP);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                _ = upkeep.tick() => self.limiter.retain_recent(),
                incoming = self.endpoint.accept() => {
                    let Some(incoming) = incoming else { break };
                    let context = Context {
                        sessions: Arc::clone(&self.sessions),
                        directory: Arc::clone(&self.directory),
                        limiter: Arc::clone(&self.limiter),
                        global: Arc::clone(&self.global),
                        hello_timeout: self.config.hello_timeout,
                        remote: Remote::of(&incoming.remote_addr()),
                    };
                    let joining = self.config.server.clone().map(|server| Joining {
                        directory: Arc::clone(&self.directory),
                        server,
                        tunnels: self.tunnels.clone(),
                        hello_timeout: self.config.hello_timeout,
                    });
                    tokio::spawn(async move {
                        let Ok(connection) = incoming.await else {
                            reject("handshake");
                            return;
                        };
                        if connection.alpn() == net::JOIN_ALPN {
                            if let Some(joining) = joining {
                                let key = net::peer_key(&connection);
                                let allowed = || context.may_enrol(key);
                                joins::serve(connection, key, joining, allowed).await;
                            }
                        } else {
                            serve(connection, context).await;
                        }
                    });
                }
            }
        }
        self.accepting.store(false, Ordering::Relaxed);
        self.sessions
            .close_all(close::SHUTDOWN, b"orchestrator shutting down");
        self.endpoint.close().await;
        tracing::info!("relay stopped");
    }
}

fn reject(reason: &'static str) {
    metrics::counter!("spawn_relay_rejected_total", "reason" => reason).increment(1);
}

fn close_with(connection: &Connection, code: u32, reason: &'static str) {
    reject(reason);
    connection.close(VarInt::from_u32(code), reason.as_bytes());
}

/// Runs one node connection: the first message decides between enrolment
/// and a normal session.
async fn serve<D: NodeDirectory>(connection: Connection, context: Context<D>) {
    let remote = context.remote.clone();
    let public_key = net::peer_key(&connection);
    let fingerprint = Fingerprint::of(&public_key);

    let Ok(Ok((mut send, mut recv))) = timeout(context.hello_timeout, connection.accept_bi()).await
    else {
        close_with(&connection, close::PROTOCOL_ERROR, "no control stream");
        return;
    };
    let Ok(Ok(Some(first))) = timeout(
        context.hello_timeout,
        read_frame::<_, NodeToServer>(&mut recv),
    )
    .await
    else {
        close_with(&connection, close::PROTOCOL_ERROR, "no hello");
        return;
    };

    let (hello, proto_ver) = match first {
        NodeToServer::Hello {
            node_id,
            proto_ver,
            agent_ver,
            os,
            arch,
            hw_fp,
        } => (
            HelloInfo {
                claimed_node_id: node_id,
                agent_ver,
                os,
                arch,
                hw_fp,
            },
            proto_ver,
        ),
        NodeToServer::Enroll {
            proto_ver,
            token,
            agent_ver,
            os,
            arch,
            hw_fp,
            hostname,
        } => {
            let request = EnrollInfo {
                token,
                agent_ver,
                os,
                arch,
                hw_fp,
                hostname,
            };
            enroll(
                &connection,
                &mut send,
                &context,
                public_key,
                proto_ver,
                request,
            )
            .await;
            return;
        }
        _ => {
            close_with(
                &connection,
                close::PROTOCOL_ERROR,
                "first message not hello",
            );
            return;
        }
    };
    if negotiate(proto_ver).is_err() {
        tracing::warn!(node = %fingerprint.short(), proto_ver, "unsupported protocol version");
        close_with(
            &connection,
            close::UNSUPPORTED_VERSION,
            "unsupported protocol version",
        );
        return;
    }

    let agent_ver = hello.agent_ver.clone();
    let (os, arch) = (hello.os, hello.arch);
    let admission = match context.directory.admit(public_key, hello).await {
        Ok(admission) => admission,
        Err(denied) => {
            let (code, reason) = match denied {
                Denied::NotEnrolled => (close::NOT_ENROLLED, "not enrolled"),
                Denied::Revoked => (close::REVOKED, "revoked"),
                Denied::Unavailable => (close::UNAVAILABLE, "unavailable"),
            };
            if matches!(denied, Denied::NotEnrolled) {
                // A computer waiting for approval asks every few seconds.
                tracing::debug!(node = %fingerprint.short(), %remote, reason, "node refused");
            } else {
                tracing::info!(node = %fingerprint.short(), %remote, reason, "node refused");
            }
            close_with(&connection, code, reason);
            return;
        }
    };

    let welcome = ServerToNode::Welcome {
        display_name: admission.display_name,
        policy_digest: Digest::from([0; 32]),
    };
    if write_frame(&mut send, &welcome).await.is_err() {
        reject("welcome failed");
        return;
    }

    let node_id = admission.node_id;
    let sessions = context.sessions;
    let generation = sessions.insert(
        SessionInfo {
            public_key,
            fingerprint,
            node_id: node_id.clone(),
            agent_ver,
            os,
            arch,
            proto_ver,
            remote: remote.to_string(),
            connected_at: std::time::SystemTime::now(),
            last_seen: std::time::SystemTime::now(),
            health: None,
        },
        connection.clone(),
    );
    tracing::info!(node = %node_id, %remote, "node connected");
    // Ends with the connection.
    tokio::spawn(tickets::serve(
        connection.clone(),
        node_id.clone(),
        Arc::clone(&context.directory),
    ));

    loop {
        match read_frame::<_, NodeToServer>(&mut recv).await {
            Ok(Some(NodeToServer::Heartbeat { health })) => sessions.heartbeat(&public_key, health),
            Ok(Some(_other)) => {
                tracing::debug!(node = %node_id, "control message not handled yet");
            }
            Ok(None) => break,
            Err(err) => {
                if connection.close_reason().is_none() {
                    tracing::warn!(node = %node_id, %err, "control stream error");
                    close_with(&connection, close::PROTOCOL_ERROR, "control stream error");
                }
                break;
            }
        }
    }

    sessions.remove(&public_key, generation);
    tracing::info!(node = %node_id, %remote, "node disconnected");
}

/// Handles an `Enroll` first message: rate limit, version, directory.
async fn enroll<D: NodeDirectory>(
    connection: &Connection,
    send: &mut SendStream,
    context: &Context<D>,
    public_key: PublicKeyBytes,
    proto_ver: u16,
    request: EnrollInfo,
) {
    let fingerprint = Fingerprint::of(&public_key);
    let remote = &context.remote;
    let outcome = |result: &'static str| {
        metrics::counter!("spawn_relay_enroll_total", "result" => result).increment(1);
    };
    if !context.may_enrol(public_key) {
        outcome("rate_limited");
        tracing::warn!(%remote, "enrolment rate limit exceeded");
        close_with(
            connection,
            close::UNAVAILABLE,
            "too many enrolment attempts",
        );
        return;
    }
    if negotiate(proto_ver).is_err() {
        outcome("unsupported_version");
        close_with(
            connection,
            close::UNSUPPORTED_VERSION,
            "unsupported protocol version",
        );
        return;
    }
    match context.directory.enroll(public_key, request).await {
        Ok(enrolled) => {
            outcome(if enrolled.pending {
                "pending"
            } else {
                "active"
            });
            tracing::info!(
                node = %enrolled.node_id,
                key = %fingerprint.short(),
                %remote,
                pending = enrolled.pending,
                "node enrolled"
            );
            let reply = ServerToNode::Enrolled {
                node_id: enrolled.node_id,
                display_name: enrolled.display_name,
                pending: enrolled.pending,
            };
            if write_frame(send, &reply).await.is_ok() {
                let _ = send.finish();
                // Let the agent read the reply and hang up first.
                let _ = timeout(ENROLLED_LINGER, connection.closed()).await;
            }
            connection.close(VarInt::from_u32(close::NORMAL), b"enrolled");
        }
        Err(EnrollDenied::Refused) => {
            outcome("refused");
            tracing::info!(key = %fingerprint.short(), %remote, "enrolment refused");
            close_with(connection, close::ENROLL_REFUSED, "enrolment refused");
        }
        Err(EnrollDenied::Unavailable) => {
            outcome("unavailable");
            close_with(connection, close::UNAVAILABLE, "enrolment unavailable");
        }
    }
}
