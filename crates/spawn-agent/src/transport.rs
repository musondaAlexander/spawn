//! The agent's single outbound connection to the orchestrator (SPAWN.md §3).
//!
//! Loop: resolve → QUIC connect (pinned orchestrator key) → open control
//! stream → `Hello` → `Welcome` → heartbeats until the connection ends →
//! jittered backoff → repeat. The orchestrator's close code decides what
//! happens next (stop on `REVOKED`, poll slowly on `NOT_ENROLLED`).

use std::{net::SocketAddr, sync::Arc, time::Duration};

use quinn::{ConnectionError, Endpoint, RecvStream, VarInt};
use spawn_core::{identity::NodeIdentity, tls};
use spawn_proto::{
    Arch, Digest, FrameError, NodeToServer, Os, PROTO_VER, ServerToNode, close, read_frame,
    write_frame,
};
use tokio::{
    sync::{mpsc, watch},
    time::{MissedTickBehavior, interval, sleep, timeout},
};

use crate::{backoff::Backoff, config::AgentConfig, health::HealthProbe};

/// Time allowed for the orchestrator to answer `Hello`.
const WELCOME_TIMEOUT: Duration = Duration::from_secs(10);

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
}

/// Maintains the orchestrator connection until `shutdown` resolves or the
/// node is revoked.
///
/// # Errors
/// [`AgentError`] only for unrecoverable local configuration problems;
/// network failures are retried forever with backoff.
pub async fn run(
    config: AgentConfig,
    identity: Arc<NodeIdentity>,
    status: watch::Sender<Status>,
    shutdown: impl Future<Output = ()>,
) -> Result<Stop, AgentError> {
    let client_config = tls::client_config(&identity, config.orchestrator_fingerprint)?;
    let mut backoff = Backoff::new(config.backoff_min, config.backoff_max);
    let mut probe = HealthProbe::new();
    tokio::pin!(shutdown);

    loop {
        let attempt = session(&config, &client_config, &mut probe, &status);
        let end = tokio::select! {
            () = &mut shutdown => return Ok(Stop::Shutdown),
            end = attempt => end,
        };
        status.send_replace(Status::default());

        match end {
            SessionEnd::Revoked | SessionEnd::Ended(Some(close::REVOKED)) => {
                tracing::error!("orchestrator revoked this node; stopping");
                return Ok(Stop::Revoked);
            }
            SessionEnd::Ended(Some(close::NOT_ENROLLED)) => {
                tracing::warn!("node not enrolled or not yet approved; retrying slowly");
                backoff.saturate();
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
                backoff.reset();
            }
            SessionEnd::Failed(reason) => tracing::warn!(%reason, "cannot connect to orchestrator"),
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

fn hello(config: &AgentConfig) -> NodeToServer {
    NodeToServer::Hello {
        node_id: config.node_id.clone(),
        proto_ver: PROTO_VER,
        agent_ver: env!("CARGO_PKG_VERSION").to_owned(),
        os: Os::current(),
        arch: Arch::current(),
        // Hardware fingerprint lands with enrolment (S3).
        hw_fp: Digest::from([0; 32]),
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
    client_config: &quinn::ClientConfig,
    probe: &mut HealthProbe,
    status: &watch::Sender<Status>,
) -> SessionEnd {
    let addr = match resolve(&config.orchestrator).await {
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
        Ok(connecting) => match connecting.await {
            Ok(connection) => connection,
            Err(err) => return SessionEnd::Failed(format!("connect to {addr}: {err}")),
        },
        Err(err) => return SessionEnd::Failed(format!("connect to {addr}: {err}")),
    };

    let end = control(config, &connection, probe, status).await;
    connection.close(VarInt::from_u32(close::NORMAL), b"");
    endpoint.wait_idle().await;
    end
}

async fn control(
    config: &AgentConfig,
    connection: &quinn::Connection,
    probe: &mut HealthProbe,
    status: &watch::Sender<Status>,
) -> SessionEnd {
    let closed = |connection: &quinn::Connection| {
        SessionEnd::Ended(connection.close_reason().as_ref().and_then(close_code))
    };

    let Ok((mut send, recv)) = connection.open_bi().await else {
        return closed(connection);
    };
    if write_frame(&mut send, &hello(config)).await.is_err() {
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
            // Closed before Welcome: the close code says why (e.g. version, enrolment).
            return match connection.closed().await {
                ref err @ ConnectionError::ApplicationClosed(_) => {
                    SessionEnd::Ended(close_code(err))
                }
                err => SessionEnd::Failed(format!("closed before welcome: {err}")),
            };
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
    let end = loop {
        tokio::select! {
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
