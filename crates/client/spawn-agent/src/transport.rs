//! The agent's single outbound connection to the orchestrator (SPAWN.md §3).
//!
//! Loop: resolve → QUIC connect (pinned orchestrator key) → open control
//! stream → `Hello` → `Welcome` → heartbeats until the connection ends →
//! jittered backoff → repeat. The orchestrator's close code decides what
//! happens next (stop on `REVOKED`, ask again on `NOT_ENROLLED`).
//!
//! A node that has no node id yet and was given an enrolment token first
//! sends `Enroll` instead of `Hello`, stores the node id it gets back, and
//! then continues as above. A pending node is refused with `NOT_ENROLLED`
//! until an admin approves it, so it keeps asking: every few seconds at
//! first, because someone is usually waiting beside it, then more slowly.
//!
//! An installed agent has one such loop ([`link`]) per control machine with
//! access; `desk` starts and ends them as the person at the computer says.

use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use spawn_core::{
    identity::{NodeIdentity, connect_code},
    net::{
        self, Accepts, Connection, ConnectionError, Endpoint, NetConfig, NetError, RecvStream,
        Relays, Route, SendStream, VarInt,
    },
};
use spawn_proto::{
    Arch, Digest, EnrollToken, FrameError, NodeId, NodeToServer, Os, PROTO_VER, PublicKeyBytes,
    ServerToNode, close, read_frame,
    screen::{self, read_opening},
    write_frame,
};
use tokio::{
    sync::{mpsc, watch},
    time::{MissedTickBehavior, interval, sleep, timeout},
};

use crate::{
    backoff::Backoff,
    config::AgentConfig,
    desk,
    exec::{self, JobSlots},
    files::Files,
    health::HealthProbe,
    host,
    screen::Screens,
    tickets::Line,
};

/// Time allowed for the orchestrator to answer `Hello` or `Enroll`.
const WELCOME_TIMEOUT: Duration = Duration::from_secs(10);
/// Time a stream of the control machine has to say what it is for.
const OPENING_TIMEOUT: Duration = Duration::from_secs(10);
/// Time allowed to reach the control machine (direct or through a relay)
/// and complete the handshake.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Connection status, observable by the tray (S12) and tests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// `true` between `Welcome` and the end of the connection.
    pub connected: bool,
    /// Display name from the last `Welcome`.
    pub display_name: Option<String>,
    /// How the connection reaches the control machine (rechecked every
    /// heartbeat: a relayed connection often turns direct after hole
    /// punching).
    pub route: Option<Route>,
    /// The control machine was reached but has not approved this node.
    pub waiting: bool,
    /// Commands the control machine is running here now.
    pub running: u32,
    /// The connection itself, for requests from this side.
    pub(crate) line: Option<Line>,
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
    /// The person at the computer asked for a new code: the key and
    /// everyone's access are to be deleted, then the agent starts again.
    NewCode,
}

/// Fatal agent errors.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    /// The network endpoint could not start.
    #[error(transparent)]
    Net(#[from] NetError),
    /// No control machine is set, and no window that could accept one.
    #[error("no control machine is set, and connecting by code needs a window")]
    Nobody,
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

/// Closes a connection when its session ends in any way, also when the
/// session is dropped: running jobs hold on to the connection, and would
/// keep a control machine's access alive after a person ended it.
struct Hold {
    connection: Connection,
    code: Arc<AtomicU32>,
}

impl Drop for Hold {
    fn drop(&mut self) {
        let code = self.code.load(Ordering::Relaxed);
        self.connection.close(VarInt::from_u32(code), b"");
    }
}

/// Maintains the orchestrator connection until `shutdown` resolves or the
/// node is revoked. With [`AgentConfig::window`] set it also serves the
/// window on this computer and lets people accept other control machines;
/// then being revoked by one of them does not stop it.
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
    let endpoint = net::endpoint(
        &identity,
        &NetConfig {
            relays: config.relays.clone(),
            bind: None,
            accept: if config.window.is_some() {
                Accepts::Asks
            } else {
                Accepts::Nothing
            },
        },
    )
    .await?;
    let stop = if let Some(address) = config.window.clone() {
        desk::run(&endpoint, config, address, identity, status, shutdown).await
    } else {
        let shutdown = async {
            shutdown.await;
            close::NORMAL
        };
        let Some(key) = config.orchestrator_key else {
            return Err(AgentError::Nobody);
        };
        link(
            endpoint.clone(),
            key,
            config,
            identity,
            status,
            None,
            shutdown,
        )
        .await
    };
    endpoint.close().await;
    Ok(stop)
}

/// Keeps this node connected to one control machine (`control`, and how to
/// reach it in `config`) until `shutdown` resolves with the code to
/// close the connection with, or the control machine refuses the node for
/// good.
pub(crate) async fn link(
    endpoint: Endpoint,
    control: PublicKeyBytes,
    mut config: AgentConfig,
    identity: Arc<NodeIdentity>,
    status: watch::Sender<Status>,
    screens: Option<Screens>,
    shutdown: impl Future<Output = u32>,
) -> Stop {
    let end_code = Arc::new(AtomicU32::new(close::NORMAL));
    let shutdown = {
        let end_code = Arc::clone(&end_code);
        async move { end_code.store(shutdown.await, Ordering::Relaxed) }
    };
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
    // Since when the control machine has answered "not approved yet".
    let mut waiting_since: Option<Instant> = None;

    loop {
        let opening = match &token {
            Some(token) => Opening::Enroll(token),
            None => Opening::Hello(&config.node_id),
        };
        let attempt = session(
            &endpoint, &control, &config, &facts, opening, &mut probe, &status, &screens, &end_code,
        );
        let end = tokio::select! {
            () = &mut shutdown => return Stop::Shutdown,
            end = attempt => end,
        };
        status.send_replace(Status {
            waiting: matches!(end, SessionEnd::Ended(Some(close::NOT_ENROLLED))),
            ..Status::default()
        });

        let mut ask_again = None;
        match end {
            SessionEnd::Enrolled {
                node_id,
                display_name,
                pending: waiting,
            } => {
                tracing::info!(node = %node_id, %display_name, pending = waiting, "enrolled");
                if waiting {
                    tracing::warn!(
                        code = %connect_code(&identity.public_key()),
                        fingerprint = %identity.fingerprint(),
                        "waiting for an admin to approve this node; give them this code"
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
                waiting_since = None;
                backoff.reset();
                continue;
            }
            SessionEnd::Revoked | SessionEnd::Ended(Some(close::REVOKED)) => {
                tracing::error!("orchestrator revoked this node; stopping");
                return Stop::Revoked;
            }
            SessionEnd::Ended(Some(close::ENROLL_REFUSED)) => {
                tracing::error!("enrolment token refused; a new token is needed");
                return Stop::EnrollRefused;
            }
            SessionEnd::Ended(Some(close::NOT_ENROLLED)) => {
                if waiting_since.is_some() {
                    tracing::debug!("still waiting for approval");
                } else {
                    tracing::warn!(
                        code = %connect_code(&identity.public_key()),
                        "node not enrolled or not yet approved; asking again regularly"
                    );
                }
                let since = *waiting_since.get_or_insert_with(Instant::now);
                ask_again = Some(backoff.approval_delay(since.elapsed()));
                // The control machine is reachable: a later network failure
                // starts from the shortest delay again.
                backoff.reset();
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
                waiting_since = None;
                backoff.reset();
            }
            SessionEnd::Failed(reason) => {
                tracing::warn!(%reason, "cannot connect to orchestrator");
            }
        }

        let delay = ask_again.unwrap_or_else(|| backoff.next_delay());
        tracing::debug!(?delay, "reconnecting after backoff");
        tokio::select! {
            () = &mut shutdown => return Stop::Shutdown,
            () = sleep(delay) => {}
        }
    }
}

/// Resolves the direct address hints; ones that do not resolve are skipped
/// (iroh can still reach the control machine through its relay).
async fn resolve_hints(hints: &str) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for hint in hints.split(',').map(str::trim).filter(|h| !h.is_empty()) {
        match tokio::net::lookup_host(hint).await {
            Ok(addrs) => out.extend(addrs),
            Err(err) => tracing::debug!(%hint, %err, "address hint does not resolve"),
        }
    }
    out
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

#[allow(
    clippy::too_many_arguments,
    reason = "one call site; a struct would only repeat the names"
)]
async fn session(
    endpoint: &Endpoint,
    control_key: &PublicKeyBytes,
    config: &AgentConfig,
    facts: &Facts,
    opening: Opening<'_>,
    probe: &mut HealthProbe,
    status: &watch::Sender<Status>,
    screens: &Option<Screens>,
    end_code: &Arc<AtomicU32>,
) -> SessionEnd {
    let direct = resolve_hints(&config.orchestrator).await;
    let relay = match &config.relays {
        Relays::Custom(urls) => urls.first().map(String::as_str),
        Relays::Public | Relays::Disabled => None,
    };
    if direct.is_empty() && config.relays == Relays::Disabled {
        return SessionEnd::Failed("no reachable address for the control machine".into());
    }
    let addr = match net::control_addr(control_key, relay, &direct) {
        Ok(addr) => addr,
        Err(err) => return SessionEnd::Failed(err.to_string()),
    };
    let connection = match timeout(CONNECT_TIMEOUT, endpoint.connect(addr, net::ALPN)).await {
        Ok(Ok(connection)) => connection,
        Ok(Err(err)) => return SessionEnd::Failed(format!("connect: {err}")),
        Err(_) => return SessionEnd::Failed("connect: timed out".into()),
    };

    let _hold = Hold {
        connection: connection.clone(),
        code: Arc::clone(end_code),
    };

    let first = first_message(&opening, facts);
    match opening {
        Opening::Enroll(_) => enrol(&connection, &first).await,
        Opening::Hello(_) => {
            let screens = (*control_key, screens.clone());
            control(config, &connection, &first, probe, status, screens).await
        }
    }
}

fn closed(connection: &Connection) -> SessionEnd {
    SessionEnd::Ended(connection.close_reason().as_ref().and_then(close_code))
}

/// Waits for the orchestrator's close after the stream ended early: the
/// close code says why (version, enrolment, revocation).
async fn closed_early(connection: &Connection, before: &str) -> SessionEnd {
    match timeout(WELCOME_TIMEOUT, connection.closed()).await {
        Ok(ref err @ ConnectionError::ApplicationClosed(_)) => SessionEnd::Ended(close_code(err)),
        Ok(err) => SessionEnd::Failed(format!("closed before {before}: {err}")),
        Err(_) => SessionEnd::Failed(format!("stream ended before {before}")),
    }
}

/// Sends `Enroll` and waits for `Enrolled` or a close.
async fn enrol(connection: &Connection, request: &NodeToServer) -> SessionEnd {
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

/// A stream the control machine opened: a job, a look at the screen, or a
/// file.
async fn serve_stream(
    send: SendStream,
    mut recv: RecvStream,
    slots: JobSlots,
    (from, screens): (PublicKeyBytes, Option<Screens>),
    files: Files,
) {
    match timeout(OPENING_TIMEOUT, read_opening(&mut recv)).await {
        Ok(Ok(Some(screen::Opening::Job(first)))) => {
            exec::serve_job(first, send, recv, slots).await;
        }
        Ok(Ok(Some(screen::Opening::Screen))) => {
            crate::screen::serve(send, recv, from, screens).await;
        }
        Ok(Ok(Some(screen::Opening::Files))) => crate::files::serve(send, recv, files).await,
        _ => tracing::warn!("a stream did not say what it is for; ignored"),
    }
}

async fn control(
    config: &AgentConfig,
    connection: &Connection,
    hello: &NodeToServer,
    probe: &mut HealthProbe,
    status: &watch::Sender<Status>,
    screens: (PublicKeyBytes, Option<Screens>),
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

    let mut route = Route::of(connection);
    tracing::info!(%display_name, route = ?route, "connected to orchestrator");
    status.send_replace(Status {
        connected: true,
        display_name: Some(display_name),
        route,
        line: Some(Line(connection.clone())),
        ..Status::default()
    });

    let mut heartbeat = interval(config.heartbeat);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Jobs arrive on streams the control machine opens; they end with the
    // connection (a lost stream kills the command).
    let slots = JobSlots::default();
    let files = Files::new(config.shared_files.clone(), &config.key_file);
    let mut running = slots.running();
    let end = loop {
        tokio::select! {
            incoming = connection.accept_bi() => match incoming {
                Ok((job_send, job_recv)) => {
                    let stream = serve_stream(
                        job_send,
                        job_recv,
                        slots.clone(),
                        screens.clone(),
                        files.clone(),
                    );
                    tokio::spawn(stream);
                }
                Err(_) => break closed(connection),
            },
            Ok(()) = running.changed() => {
                let now = *running.borrow_and_update();
                status.send_modify(|status| status.running = now);
            }
            _ = heartbeat.tick() => {
                let now = Route::of(connection);
                if now != route {
                    tracing::info!(route = ?now, "connection route changed");
                    route = now;
                    status.send_modify(|status| status.route = now);
                }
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
