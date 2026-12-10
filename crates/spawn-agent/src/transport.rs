//! The agent's single outbound connection to the orchestrator (SPAWN.md §3).
//!
//! Loop: resolve → QUIC connect (pinned orchestrator key) → open control
//! stream → `Hello` → `Welcome` → heartbeats until the connection ends →
//! jittered backoff → repeat. The orchestrator's close code decides what
//! happens next (stop on `REVOKED`, poll slowly on `NOT_ENROLLED`).
//!
//! A node that has no node id yet and was given an enrolment token first
//! sends `Enroll` instead of `Hello`, stores the node id it gets back, and
//! then continues as above. A pending node is refused with `NOT_ENROLLED`
//! until an admin approves it, so it keeps polling slowly.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use quinn::{ConnectionError, Endpoint, RecvStream, VarInt};
use spawn_core::{identity::NodeIdentity, tls};
use spawn_proto::{
    Arch, Digest, EnrollToken, FrameError, NodeId, NodeToServer, Os, PROTO_VER, ServerToNode,
    close, read_frame, write_frame,
};
use tokio::{
    sync::{mpsc, watch},
    time::{MissedTickBehavior, interval, sleep, timeout},
};

use crate::{
    backoff::Backoff,
    config::AgentConfig,
    exec::{self, JobSlots},
    health::HealthProbe,
    host,
};

/// Time allowed for the orchestrator to answer `Hello` or `Enroll`.
const WELCOME_TIMEOUT: Duration = Duration::from_secs(10);
/// Time allowed for the QUIC handshake, so a stale address is given up
/// quickly and the next one tried.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Connection status, observable by the tray (S12) and tests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// `true` between `Welcome` and the end of the connection.
    pub connected: bool,
    /// Display name from the last `Welcome`.
    pub display_name: Option<String>,
}

/// Why [`run`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The shutdown signal fired.
    Shutdown,
    /// The orchestrator revoked this node; credentials must not be reused.
    Revoked,
    /// The enrolment token was refused (bad, expired or already used, or
    /// this key is already enrolled). A new token is needed.
    EnrollRefused,
}

/// Fatal agent errors.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    /// TLS configuration could not be built from the identity.
    #[error(transparent)]
    Tls(#[from] tls::TlsError),
}

/// How one connection attempt ended.
#[derive(Debug)]
enum SessionEnd {
    /// Never reached `Welcome`.
    Failed(String),
    /// Was connected, then the connection ended with this close code (if any).
    Ended(Option<u32>),
    /// The orchestrator sent `Revoke`.
    Revoked,
    /// Enrolment succeeded.
    Enrolled {
        node_id: NodeId,
        display_name: String,
        pending: bool,
    },
}

/// What this machine reports about itself, computed once per run.
struct Facts {
    hw_fp: Digest,
    hostname: String,
}

/// The first message of a connection.
enum Opening<'a> {
    Hello(&'a NodeId),
    Enroll(&'a EnrollToken),
}

/// Maintains the orchestrator connection until `shutdown` resolves or the
/// node is revoked.
///
/// # Errors
/// [`AgentError`] only for unrecoverable local configuration problems;
/// network failures are retried forever with backoff.
pub async fn run(
    mut config: AgentConfig,
    identity: Arc<NodeIdentity>,
    status: watch::Sender<Status>,
    shutdown: impl Future<Output = ()>,
) -> Result<Stop, AgentError> {
    let client_config = tls::client_config(&identity, config.orchestrator_fingerprint)?;
    let mut backoff = Backoff::new(config.backoff_min, config.backoff_max);
    let mut probe = HealthProbe::new();
    let facts = Facts {
        hw_fp: host::hardware_fingerprint(),
        hostname: host::hostname(),
    };
    tokio::pin!(shutdown);

    if let Some(path) = &config.node_id_file {
        match host::load_node_id(path) {
            Ok(Some(id)) => config.node_id = id,
            Ok(None) => {}
            Err(err) => tracing::warn!(%err, file = %path.display(), "cannot read the node id"),
        }
    }
    let mut token = config.enroll_token.take();
    if token.is_none()
        && config.node_id.0.is_empty()
        && let Some(path) = &config.enroll_token_file
        && let Ok(text) = std::fs::read_to_string(path)
        && !text.trim().is_empty()
    {
        token = Some(EnrollToken::new(text.trim().to_owned()));
    }
    if token.is_some() && !config.node_id.0.is_empty() {
        tracing::info!(node = %config.node_id, "already enrolled; ignoring the enrolment token");
        token = None;
    }
    let mut pending = false;
    let targets: Vec<String> = config
        .orchestrator
        .split(',')
        .map(str::trim)
        .filter(|target| !target.is_empty())
        .map(str::to_owned)
        .collect();
    let mut target = 0;

    loop {
        let opening = match &token {
            Some(token) => Opening::Enroll(token),
            None => Opening::Hello(&config.node_id),
        };
        let address = targets
            .get(target % targets.len().max(1))
            .map_or("", String::as_str);
        let attempt = session(
            &config,
            address,
            &client_config,
            &facts,
            opening,
            &mut probe,
            &status,
        );
        let end = tokio::select! {
            () = &mut shutdown => return Ok(Stop::Shutdown),
            end = attempt => end,
        };
        status.send_replace(Status::default());

        match end {
            SessionEnd::Enrolled {
                node_id,
                display_name,
                pending: waiting,
            } => {
                tracing::info!(node = %node_id, %display_name, pending = waiting, "enrolled");
                if waiting {
                    tracing::warn!(
                        fingerprint = %identity.fingerprint(),
                        "waiting for an admin to approve this node; compare this fingerprint"
                    );
                }
                if let Some(path) = &config.node_id_file
                    && let Err(err) = host::save_node_id(path, &node_id)
                {
                    tracing::error!(%err, file = %path.display(), "cannot save the node id");
                }
                config.node_id = node_id;
                token = None;
                if let Some(path) = &config.enroll_token_file {
                    let _ = std::fs::remove_file(path);
                }
                pending = waiting;
                backoff.reset();
                continue;
            }
            SessionEnd::Revoked | SessionEnd::Ended(Some(close::REVOKED)) => {
                tracing::error!("orchestrator revoked this node; stopping");
                return Ok(Stop::Revoked);
            }
            SessionEnd::Ended(Some(close::ENROLL_REFUSED)) => {
                tracing::error!("enrolment token refused; a new token is needed");
                return Ok(Stop::EnrollRefused);
            }
            SessionEnd::Ended(Some(close::NOT_ENROLLED)) => {
                if pending {
                    tracing::info!("still waiting for approval; retrying slowly");
                } else {
                    tracing::warn!("node not enrolled or not yet approved; retrying slowly");
                }
                backoff.saturate();
            }
            SessionEnd::Ended(Some(close::UNAVAILABLE)) => {
                tracing::warn!("orchestrator unavailable; retrying");
            }
            SessionEnd::Ended(Some(close::UNSUPPORTED_VERSION)) => {
                tracing::error!(
                    proto_ver = PROTO_VER,
                    "orchestrator rejected our protocol version"
                );
                backoff.saturate();
            }
            SessionEnd::Ended(code) => {
                tracing::info!(?code, "disconnected from orchestrator");
                pending = false;
                backoff.reset();
            }
            SessionEnd::Failed(reason) => {
                tracing::warn!(%reason, "cannot connect to orchestrator");
                // Try the next address the setup gave us.
                target += 1;
            }
        }

        let delay = backoff.next_delay();
        tracing::debug!(?delay, "reconnecting after backoff");
        tokio::select! {
            () = &mut shutdown => return Ok(Stop::Shutdown),
            () = sleep(delay) => {}
        }
    }
}

async fn resolve(target: &str) -> Result<SocketAddr, String> {
    tokio::net::lookup_host(target)
        .await
        .map_err(|err| format!("cannot resolve {target}: {err}"))?
        .next()
        .ok_or_else(|| format!("{target} resolved to no address"))
}

fn first_message(opening: &Opening<'_>, facts: &Facts) -> NodeToServer {
    let agent_ver = env!("CARGO_PKG_VERSION").to_owned();
    match opening {
        Opening::Hello(node_id) => NodeToServer::Hello {
            node_id: (*node_id).clone(),
            proto_ver: PROTO_VER,
            agent_ver,
            os: Os::current(),
            arch: Arch::current(),
            hw_fp: facts.hw_fp,
        },
        Opening::Enroll(token) => NodeToServer::Enroll {
            proto_ver: PROTO_VER,
            token: (*token).clone(),
            agent_ver,
            os: Os::current(),
            arch: Arch::current(),
            hw_fp: facts.hw_fp,
            hostname: facts.hostname.clone(),
        },
    }
}

fn close_code(error: &ConnectionError) -> Option<u32> {
    match error {
        ConnectionError::ApplicationClosed(close) => {
            u32::try_from(close.error_code.into_inner()).ok()
        }
        _ => None,
    }
}

/// Reads control-stream frames into a channel. Reading lives in its own task
/// because `read_frame` is not cancel-safe and must never race a timer.
async fn read_loop(
    mut recv: RecvStream,
    tx: mpsc::Sender<Result<Option<ServerToNode>, FrameError>>,
) {
    loop {
        let frame = read_frame::<_, ServerToNode>(&mut recv).await;
        let done = !matches!(frame, Ok(Some(_)));
        if tx.send(frame).await.is_err() || done {
            return;
        }
    }
}

async fn session(
    config: &AgentConfig,
    address: &str,
    client_config: &quinn::ClientConfig,
    facts: &Facts,
    opening: Opening<'_>,
    probe: &mut HealthProbe,
    status: &watch::Sender<Status>,
) -> SessionEnd {
    let addr = match resolve(address).await {
        Ok(addr) => addr,
        Err(reason) => return SessionEnd::Failed(reason),
    };
    let bind: SocketAddr = if addr.is_ipv4() {
        SocketAddr::from(([0, 0, 0, 0], 0))
    } else {
        SocketAddr::from(([0_u16; 8], 0))
    };
    let mut endpoint = match Endpoint::client(bind) {
        Ok(endpoint) => endpoint,
        Err(err) => return SessionEnd::Failed(format!("cannot open UDP socket: {err}")),
    };
    endpoint.set_default_client_config(client_config.clone());

    let connection = match endpoint.connect(addr, tls::SERVER_NAME) {
        Ok(connecting) => match timeout(CONNECT_TIMEOUT, connecting).await {
            Ok(Ok(connection)) => connection,
            Ok(Err(err)) => return SessionEnd::Failed(format!("connect to {addr}: {err}")),
            Err(_) => return SessionEnd::Failed(format!("connect to {addr}: timed out")),
        },
        Err(err) => return SessionEnd::Failed(format!("connect to {addr}: {err}")),
    };

    let first = first_message(&opening, facts);
    let end = match opening {
        Opening::Enroll(_) => enrol(&connection, &first).await,
        Opening::Hello(_) => control(config, &connection, &first, probe, status).await,
    };
    connection.close(VarInt::from_u32(close::NORMAL), b"");
    endpoint.wait_idle().await;
    end
}

fn closed(connection: &quinn::Connection) -> SessionEnd {
    SessionEnd::Ended(connection.close_reason().as_ref().and_then(close_code))
}

/// Waits for the orchestrator's close after the stream ended early: the
/// close code says why (version, enrolment, revocation).
async fn closed_early(connection: &quinn::Connection, before: &str) -> SessionEnd {
    match timeout(WELCOME_TIMEOUT, connection.closed()).await {
        Ok(ref err @ ConnectionError::ApplicationClosed(_)) => SessionEnd::Ended(close_code(err)),
        Ok(err) => SessionEnd::Failed(format!("closed before {before}: {err}")),
        Err(_) => SessionEnd::Failed(format!("stream ended before {before}")),
    }
}

/// Sends `Enroll` and waits for `Enrolled` or a close.
async fn enrol(connection: &quinn::Connection, request: &NodeToServer) -> SessionEnd {
    let Ok((mut send, mut recv)) = connection.open_bi().await else {
        return closed(connection);
    };
    if write_frame(&mut send, request).await.is_err() {
        return closed(connection);
    }
    match timeout(WELCOME_TIMEOUT, read_frame::<_, ServerToNode>(&mut recv)).await {
        Ok(Ok(Some(ServerToNode::Enrolled {
            node_id,
            display_name,
            pending,
        }))) => SessionEnd::Enrolled {
            node_id,
            display_name,
            pending,
        },
        Ok(Ok(Some(other))) => SessionEnd::Failed(format!("expected Enrolled, got {other:?}")),
        Ok(_) => closed_early(connection, "enrolment").await,
        Err(_) => SessionEnd::Failed("no enrolment answer from orchestrator".into()),
    }
}

async fn control(
    config: &AgentConfig,
    connection: &quinn::Connection,
    hello: &NodeToServer,
    probe: &mut HealthProbe,
    status: &watch::Sender<Status>,
) -> SessionEnd {
    let Ok((mut send, recv)) = connection.open_bi().await else {
        return closed(connection);
    };
    if write_frame(&mut send, hello).await.is_err() {
        return closed(connection);
    }

    let (tx, mut rx) = mpsc::channel(16);
    let reader = tokio::spawn(read_loop(recv, tx));

    let display_name = match timeout(WELCOME_TIMEOUT, rx.recv()).await {
        Ok(Some(Ok(Some(ServerToNode::Welcome { display_name, .. })))) => display_name,
        Ok(Some(Ok(Some(other)))) => {
            reader.abort();
            return SessionEnd::Failed(format!("expected Welcome, got {other:?}"));
        }
        Ok(_) => {
            reader.abort();
            return closed_early(connection, "welcome").await;
        }
        Err(_) => {
            reader.abort();
            return SessionEnd::Failed("no welcome from orchestrator".into());
        }
    };

    tracing::info!(%display_name, "connected to orchestrator");
    status.send_replace(Status {
        connected: true,
        display_name: Some(display_name),
    });

    let mut heartbeat = interval(config.heartbeat);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Jobs arrive on streams the control machine opens; they end with the
    // connection (a lost stream kills the command).
    let slots = JobSlots::default();
    let end = loop {
        tokio::select! {
            incoming = connection.accept_bi() => match incoming {
                Ok((job_send, job_recv)) => {
                    tokio::spawn(exec::serve_job(job_send, job_recv, slots.clone()));
                }
                Err(_) => break closed(connection),
            },
            _ = heartbeat.tick() => {
                let message = NodeToServer::Heartbeat { health: probe.sample() };
                if write_frame(&mut send, &message).await.is_err() {
                    break closed(connection);
                }
            }
            message = rx.recv() => match message {
                Some(Ok(Some(ServerToNode::Revoke))) => break SessionEnd::Revoked,
                Some(Ok(Some(other))) => {
                    tracing::debug!(?other, "control message not handled yet");
                }
                _ => break closed(connection),
            },
        }
    };
    reader.abort();
    end
}
