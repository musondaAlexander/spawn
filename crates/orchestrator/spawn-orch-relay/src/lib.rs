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
//! The relay never decides who a node is: the [`NodeDirectory`] does (the
//! registry, wired in by the orchestrator binary).

mod jobs;
mod sessions;

use std::{
    net::{IpAddr, SocketAddr},
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use governor::{Quota, RateLimiter, clock::DefaultClock, state::keyed::HashMapStateStore};
use quinn::{Connection, Endpoint, VarInt};
use spawn_core::{
    identity::{Fingerprint, NodeIdentity},
    tls,
};
use spawn_proto::{NodeToServer, ServerToNode, close, negotiate, read_frame, write_frame};
use tokio::time::timeout;

pub use jobs::{ExecRequest, JobError, JobEvent, JobHandle};
pub use sessions::{SessionInfo, Sessions};
/// Protocol types that appear in the relay's interfaces.
pub use spawn_proto::{
    Arch, Digest, EnrollToken, HealthSummary, NodeId, Os, OutputStream, PublicKeyBytes, Shell,
};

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
}

type EnrollLimiter = RateLimiter<IpAddr, HashMapStateStore<IpAddr>, DefaultClock>;

/// Relay settings.
#[derive(Debug, Clone)]
pub struct RelayConfig {
    /// UDP address to listen on.
    pub listen: SocketAddr,
    /// Time allowed for a new connection to open its control stream and send `Hello`.
    pub hello_timeout: Duration,
    /// Enrolment attempts allowed per source IP in a burst.
    pub enroll_burst: NonZeroU32,
    /// One more enrolment attempt per source IP is allowed after this long.
    pub enroll_replenish: Duration,
}

impl RelayConfig {
    /// Defaults for `listen`: a 10 s hello timeout, and at most 5 enrolment
    /// attempts per source IP, then one every 12 s.
    #[must_use]
    pub fn new(listen: SocketAddr) -> Self {
        Self {
            listen,
            hello_timeout: Duration::from_secs(10),
            enroll_burst: NonZeroU32::new(5).unwrap_or(NonZeroU32::MIN),
            enroll_replenish: Duration::from_secs(12),
        }
    }
}

/// Relay start-up errors.
#[derive(Debug, thiserror::Error)]
pub enum RelayError {
    /// TLS configuration failed.
    #[error(transparent)]
    Tls(#[from] tls::TlsError),
    /// The enrolment rate limit is zero.
    #[error("invalid enrolment rate limit")]
    RateLimit,
    /// Binding the UDP socket failed.
    #[error("cannot listen on {addr}: {source}")]
    Bind {
        /// Requested address.
        addr: SocketAddr,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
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
    config: RelayConfig,
    accepting: Arc<AtomicBool>,
}

/// Per-connection context shared by the accept loop.
struct Context<D> {
    sessions: Arc<Sessions>,
    directory: Arc<D>,
    limiter: Arc<EnrollLimiter>,
    hello_timeout: Duration,
}

impl<D: NodeDirectory> Relay<D> {
    /// Binds the QUIC endpoint. Must be called inside a Tokio runtime.
    ///
    /// # Errors
    /// [`RelayError`] if TLS setup, the rate limit or binding fails.
    pub fn bind(
        identity: &NodeIdentity,
        config: RelayConfig,
        directory: Arc<D>,
    ) -> Result<Self, RelayError> {
        let quota = Quota::with_period(config.enroll_replenish)
            .ok_or(RelayError::RateLimit)?
            .allow_burst(config.enroll_burst);
        let server = tls::server_config(identity)?;
        let endpoint =
            Endpoint::server(server, config.listen).map_err(|source| RelayError::Bind {
                addr: config.listen,
                source,
            })?;
        Ok(Self {
            endpoint,
            sessions: Arc::new(Sessions::default()),
            directory,
            limiter: Arc::new(RateLimiter::hashmap(quota)),
            config,
            accepting: Arc::new(AtomicBool::new(true)),
        })
    }

    /// The bound address (useful when listening on port 0).
    ///
    /// # Errors
    /// I/O error from the socket.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    /// Live session table.
    #[must_use]
    pub fn sessions(&self) -> Arc<Sessions> {
        Arc::clone(&self.sessions)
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
                        hello_timeout: self.config.hello_timeout,
                    };
                    tokio::spawn(async move {
                        if let Ok(connection) = incoming.await {
                            serve(connection, context).await;
                        } else {
                            reject("handshake");
                        }
                    });
                }
            }
        }
        self.accepting.store(false, Ordering::Relaxed);
        self.endpoint.close(
            VarInt::from_u32(close::SHUTDOWN),
            b"orchestrator shutting down",
        );
        self.endpoint.wait_idle().await;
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
    let remote = connection.remote_address();
    let Some(public_key) = tls::peer_public_key(&connection) else {
        close_with(&connection, close::PROTOCOL_ERROR, "no client key");
        return;
    };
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
            tracing::info!(node = %fingerprint.short(), %remote, reason, "node refused");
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
            remote,
            connected_at: std::time::SystemTime::now(),
            last_seen: std::time::SystemTime::now(),
            health: None,
        },
        connection.clone(),
    );
    tracing::info!(node = %node_id, %remote, "node connected");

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
    send: &mut quinn::SendStream,
    context: &Context<D>,
    public_key: PublicKeyBytes,
    proto_ver: u16,
    request: EnrollInfo,
) {
    let fingerprint = Fingerprint::of(&public_key);
    let remote = connection.remote_address();
    let outcome = |result: &'static str| {
        metrics::counter!("spawn_relay_enroll_total", "result" => result).increment(1);
    };
    if context.limiter.check_key(&remote.ip()).is_err() {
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
