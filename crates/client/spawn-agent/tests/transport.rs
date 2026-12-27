//! Agent ⇄ relay over real QUIC on loopback (S2 and S3 exit criteria,
//! in-process). The registry is replaced by an in-memory [`TestDirectory`];
//! the orchestrator crate tests the real wiring.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{
    collections::HashMap,
    net::SocketAddr,
    num::NonZeroU32,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use spawn_agent::{AgentConfig, Status, Stop, host};
use spawn_core::{
    identity::NodeIdentity,
    net::{self, NetConfig, Relays, Route},
};
use spawn_orch_relay::{
    Admission, Denied, EnrollDenied, EnrollInfo, EnrolledNode, ExecRequest, HelloInfo, JobEvent,
    NodeDirectory, OutputStream, Relay, RelayConfig, Sessions, Shell,
};
use spawn_proto::{
    Arch, Digest, EnrollToken, NodeId, NodeToServer, Os, PublicKeyBytes, close, write_frame,
};
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};

const TOKEN: &str = "se_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Pending,
    Active,
    Revoked,
}

#[derive(Debug, Clone)]
struct Entry {
    node_id: NodeId,
    state: State,
    hostname: String,
    hw_fp: Digest,
}

/// In-memory stand-in for the registry.
#[derive(Default)]
struct TestDirectory {
    /// Admit any key, named after its fingerprint (the S2 behaviour).
    open: bool,
    /// Unused enrolment tokens.
    tokens: Mutex<Vec<String>>,
    nodes: Mutex<HashMap<PublicKeyBytes, Entry>>,
}

impl TestDirectory {
    fn open() -> Arc<Self> {
        Arc::new(Self {
            open: true,
            ..Self::default()
        })
    }

    fn with_token(token: &str) -> Arc<Self> {
        Arc::new(Self {
            tokens: Mutex::new(vec![token.to_owned()]),
            ..Self::default()
        })
    }

    fn entry(&self, key: &PublicKeyBytes) -> Option<Entry> {
        self.nodes.lock().unwrap().get(key).cloned()
    }

    fn set_state(&self, key: &PublicKeyBytes, state: State) {
        self.nodes.lock().unwrap().get_mut(key).unwrap().state = state;
    }
}

impl NodeDirectory for TestDirectory {
    async fn admit(&self, key: PublicKeyBytes, _hello: HelloInfo) -> Result<Admission, Denied> {
        if self.open {
            let short = spawn_core::identity::Fingerprint::of(&key).short();
            return Ok(Admission {
                node_id: NodeId::from(format!("n_{}", &key.to_hex()[..8])),
                display_name: format!("node {short}"),
            });
        }
        match self.entry(&key) {
            Some(Entry {
                node_id,
                state: State::Active,
                hostname,
                ..
            }) => Ok(Admission {
                node_id,
                display_name: hostname,
            }),
            Some(Entry {
                state: State::Revoked,
                ..
            }) => Err(Denied::Revoked),
            _ => Err(Denied::NotEnrolled),
        }
    }

    async fn enroll(
        &self,
        key: PublicKeyBytes,
        request: EnrollInfo,
    ) -> Result<EnrolledNode, EnrollDenied> {
        let mut nodes = self.nodes.lock().unwrap();
        if nodes.contains_key(&key) {
            return Err(EnrollDenied::Refused);
        }
        let mut tokens = self.tokens.lock().unwrap();
        let Some(index) = tokens.iter().position(|t| t == request.token.expose()) else {
            return Err(EnrollDenied::Refused);
        };
        tokens.remove(index);
        let node_id = NodeId::from(format!("n_{:08x}", nodes.len() + 1));
        nodes.insert(
            key,
            Entry {
                node_id: node_id.clone(),
                state: State::Pending,
                hostname: request.hostname.clone(),
                hw_fp: request.hw_fp,
            },
        );
        Ok(EnrolledNode {
            node_id,
            display_name: request.hostname,
            pending: true,
        })
    }
}

struct RunningRelay {
    addr: SocketAddr,
    sessions: Arc<Sessions>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl RunningRelay {
    async fn start(identity: &NodeIdentity, listen: SocketAddr) -> Self {
        Self::with(identity, RelayConfig::new(listen), TestDirectory::open()).await
    }

    async fn with(
        identity: &NodeIdentity,
        config: RelayConfig,
        directory: Arc<TestDirectory>,
    ) -> Self {
        // A restarted relay rebinds its old port, which the previous endpoint
        // may still be releasing when the machine is busy.
        let mut tries = 0;
        let relay = loop {
            match Relay::bind(identity, config.clone(), Arc::clone(&directory)).await {
                Ok(relay) => break relay,
                Err(err) => {
                    tries += 1;
                    assert!(tries < 50, "cannot bind the relay: {err}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        };
        let addr = relay.local_addr().unwrap();
        let sessions = relay.sessions();
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(relay.run(async {
            let _ = stopped.await;
        }));
        Self {
            addr,
            sessions,
            stop,
            task,
        }
    }

    async fn shutdown(self) {
        let _ = self.stop.send(());
        self.task.await.unwrap();
    }
}

struct RunningAgent {
    identity: Arc<NodeIdentity>,
    status: watch::Receiver<Status>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<Stop>,
}

fn fast_config(orchestrator: SocketAddr, pin: &NodeIdentity) -> AgentConfig {
    let mut config = AgentConfig::new(
        pin.public_key(),
        orchestrator.to_string(),
        PathBuf::from("unused-in-tests"),
    );
    // Loopback only: no relay servers in tests.
    config.relays = Relays::Disabled;
    config.heartbeat = Duration::from_millis(100);
    config.backoff_min = Duration::from_millis(50);
    config.backoff_max = Duration::from_millis(200);
    config
}

fn start_agent(config: AgentConfig) -> RunningAgent {
    start_agent_with(config, Arc::new(NodeIdentity::generate().unwrap()))
}

fn start_agent_with(config: AgentConfig, identity: Arc<NodeIdentity>) -> RunningAgent {
    let (status_tx, status) = watch::channel(Status::default());
    let (stop, stopped) = oneshot::channel::<()>();
    let task = tokio::spawn(spawn_agent::run(
        config,
        Arc::clone(&identity),
        status_tx,
        async {
            let _ = stopped.await;
        },
    ));
    let task = tokio::spawn(async move { task.await.unwrap().unwrap() });
    RunningAgent {
        identity,
        status,
        stop,
        task,
    }
}

impl RunningAgent {
    async fn shutdown(self) -> Stop {
        let _ = self.stop.send(());
        self.task.await.unwrap()
    }

    /// Waits for the agent to stop by itself.
    async fn stopped(self) -> Stop {
        tokio::time::timeout(Duration::from_secs(10), self.task)
            .await
            .expect("agent did not stop")
            .unwrap()
    }
}

/// Opens a raw connection and sends one first message; returns the close code.
async fn raw_attempt(relay: SocketAddr, pin: &NodeIdentity, first: &NodeToServer) -> u64 {
    let client = NodeIdentity::generate().unwrap();
    let endpoint = net::endpoint(
        &client,
        &NetConfig {
            relays: Relays::Disabled,
            ..NetConfig::default()
        },
    )
    .await
    .unwrap();
    let target = net::control_addr(&pin.public_key(), None, &[relay]).unwrap();
    let connection = endpoint.connect(target, net::ALPN).await.unwrap();
    let (mut send, _recv) = connection.open_bi().await.unwrap();
    write_frame(&mut send, first).await.unwrap();
    match connection.closed().await {
        net::ConnectionError::ApplicationClosed(reason) => reason.error_code.into_inner(),
        other => panic!("expected an application close, got {other}"),
    }
}

fn enroll_message(token: &str) -> NodeToServer {
    NodeToServer::Enroll {
        proto_ver: spawn_proto::PROTO_VER,
        token: EnrollToken::new(token.to_owned()),
        agent_ver: "0.0.0".into(),
        os: Os::current(),
        arch: Arch::current(),
        hw_fp: Digest::from([0; 32]),
        hostname: "raw".into(),
    }
}

async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn loopback() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 0))
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_connects_and_heartbeats() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let relay = RunningRelay::start(&orchestrator, loopback()).await;
    let agent = start_agent(fast_config(relay.addr, &orchestrator));

    eventually("session with heartbeat health", || {
        relay
            .sessions
            .get(&agent.identity.public_key())
            .is_some_and(|s| s.health.is_some())
    })
    .await;

    let session = relay.sessions.get(&agent.identity.public_key()).unwrap();
    assert_eq!(session.os, Os::current());
    assert_eq!(session.arch, Arch::current());
    assert_eq!(session.agent_ver, env!("CARGO_PKG_VERSION"));
    assert_eq!(session.fingerprint, agent.identity.fingerprint());

    let status = agent.status.borrow().clone();
    assert!(status.connected);
    assert!(
        status
            .display_name
            .unwrap()
            .contains(&agent.identity.fingerprint().short())
    );
    eventually("the status shows a direct route (loopback)", || {
        agent.status.borrow().route == Some(Route::Direct)
    })
    .await;

    assert_eq!(agent.shutdown().await, Stop::Shutdown);
    eventually("session removed after agent shutdown", || {
        relay.sessions.is_empty()
    })
    .await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_orchestrator_pin_never_connects() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let impostor_pin = NodeIdentity::generate().unwrap();
    let relay = RunningRelay::start(&orchestrator, loopback()).await;
    let agent = start_agent(fast_config(relay.addr, &impostor_pin));

    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(
        relay.sessions.is_empty(),
        "relay admitted an agent with a wrong pin"
    );
    assert!(!agent.status.borrow().connected);

    agent.shutdown().await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unsupported_protocol_version_gets_a_clean_refusal() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let relay = RunningRelay::start(&orchestrator, loopback()).await;

    let hello = NodeToServer::Hello {
        node_id: NodeId::from(""),
        proto_ver: 99,
        agent_ver: "9.9.9".into(),
        os: Os::current(),
        arch: Arch::current(),
        hw_fp: Digest::from([0; 32]),
    };
    let code = raw_attempt(relay.addr, &orchestrator, &hello).await;
    assert_eq!(code, u64::from(close::UNSUPPORTED_VERSION));
    assert!(relay.sessions.is_empty());
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_reconnects_after_orchestrator_restart() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let first = RunningRelay::start(&orchestrator, loopback()).await;
    let addr = first.addr;
    let agent = start_agent(fast_config(addr, &orchestrator));
    let key = agent.identity.public_key();

    eventually("first connection", || first.sessions.get(&key).is_some()).await;
    first.shutdown().await;
    eventually("agent notices the restart", || {
        !agent.status.borrow().connected
    })
    .await;

    let second = RunningRelay::start(&orchestrator, addr).await;
    eventually("reconnected to the restarted relay", || {
        second.sessions.get(&key).is_some()
    })
    .await;
    // The relay records the session as it sends Welcome; the agent flips its
    // status when Welcome arrives, so wait rather than assert immediately.
    eventually("agent reports connected again", || {
        agent.status.borrow().connected
    })
    .await;

    agent.shutdown().await;
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_enrols_waits_for_approval_then_connects() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let directory = TestDirectory::with_token(TOKEN);
    let relay = RunningRelay::with(
        &orchestrator,
        RelayConfig::new(loopback()),
        Arc::clone(&directory),
    )
    .await;
    let state = tempfile::tempdir().unwrap();
    let node_id_file = host::node_id_file(&state.path().join("node.key"));
    let mut config = fast_config(relay.addr, &orchestrator);
    config.node_id_file = Some(node_id_file.clone());
    config.enroll_token = Some(EnrollToken::new(TOKEN.to_owned()));
    let agent = start_agent(config);
    let key = agent.identity.public_key();

    eventually("enrolled as pending", || directory.entry(&key).is_some()).await;
    let entry = directory.entry(&key).unwrap();
    assert_eq!(entry.state, State::Pending);
    assert_eq!(entry.hostname, host::hostname());
    assert_eq!(entry.hw_fp, host::hardware_fingerprint());
    eventually("node id saved", || {
        host::load_node_id(&node_id_file).unwrap() == Some(entry.node_id.clone())
    })
    .await;
    assert!(
        directory.tokens.lock().unwrap().is_empty(),
        "token not used up"
    );

    // Pending nodes are refused and keep polling.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(relay.sessions.is_empty());
    assert!(!agent.status.borrow().connected);

    directory.set_state(&key, State::Active);
    eventually("connected after approval", || {
        relay.sessions.get(&key).is_some() && agent.status.borrow().connected
    })
    .await;
    let session = relay.sessions.get(&key).unwrap();
    assert_eq!(session.node_id, entry.node_id);
    assert_eq!(
        agent.status.borrow().display_name.as_deref(),
        Some(entry.hostname.as_str())
    );

    assert_eq!(agent.shutdown().await, Stop::Shutdown);
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn enrolled_agent_ignores_its_token_after_a_restart() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let directory = TestDirectory::with_token(TOKEN);
    let relay = RunningRelay::with(
        &orchestrator,
        RelayConfig::new(loopback()),
        Arc::clone(&directory),
    )
    .await;
    let state = tempfile::tempdir().unwrap();
    let identity = Arc::new(NodeIdentity::generate().unwrap());
    let key = identity.public_key();
    let mut config = fast_config(relay.addr, &orchestrator);
    config.node_id_file = Some(host::node_id_file(&state.path().join("node.key")));
    config.enroll_token = Some(EnrollToken::new(TOKEN.to_owned()));

    let first = start_agent_with(config.clone(), Arc::clone(&identity));
    eventually("enrolled", || directory.entry(&key).is_some()).await;
    eventually("node id saved", || {
        config
            .node_id_file
            .as_deref()
            .is_some_and(|path| host::load_node_id(path).unwrap().is_some())
    })
    .await;
    first.shutdown().await;
    directory.set_state(&key, State::Active);

    // Same key, same (now used) token: must connect, not re-enrol and stop.
    let second = start_agent_with(config, identity);
    eventually("reconnected", || relay.sessions.get(&key).is_some()).await;
    assert_eq!(second.shutdown().await, Stop::Shutdown);
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_token_stops_the_agent() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let directory = TestDirectory::with_token(TOKEN);
    let relay = RunningRelay::with(
        &orchestrator,
        RelayConfig::new(loopback()),
        Arc::clone(&directory),
    )
    .await;
    let mut config = fast_config(relay.addr, &orchestrator);
    config.enroll_token = Some(EnrollToken::new(format!("se_{}", "ff".repeat(32))));
    let agent = start_agent(config);

    assert_eq!(agent.stopped().await, Stop::EnrollRefused);
    assert!(directory.nodes.lock().unwrap().is_empty());
    assert_eq!(directory.tokens.lock().unwrap().len(), 1, "token consumed");
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revoked_node_is_refused_and_the_agent_stops() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let directory = TestDirectory::with_token(TOKEN);
    let relay = RunningRelay::with(
        &orchestrator,
        RelayConfig::new(loopback()),
        Arc::clone(&directory),
    )
    .await;
    let mut config = fast_config(relay.addr, &orchestrator);
    config.enroll_token = Some(EnrollToken::new(TOKEN.to_owned()));
    let agent = start_agent(config);
    let key = agent.identity.public_key();
    eventually("enrolled", || directory.entry(&key).is_some()).await;
    directory.set_state(&key, State::Revoked);

    assert_eq!(agent.stopped().await, Stop::Revoked);
    assert!(relay.sessions.is_empty());
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn enrolment_attempts_are_rate_limited_per_source_address() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let mut config = RelayConfig::new(loopback());
    config.enroll_burst = NonZeroU32::new(2).unwrap();
    config.enroll_replenish = Duration::from_secs(3600);
    let relay = RunningRelay::with(&orchestrator, config, TestDirectory::with_token(TOKEN)).await;
    let bad = enroll_message(&format!("se_{}", "ff".repeat(32)));

    for _ in 0..2 {
        let code = raw_attempt(relay.addr, &orchestrator, &bad).await;
        assert_eq!(code, u64::from(close::ENROLL_REFUSED));
    }
    // Over the limit, even a good token is turned away without a lookup.
    let code = raw_attempt(relay.addr, &orchestrator, &enroll_message(TOKEN)).await;
    assert_eq!(code, u64::from(close::UNAVAILABLE));

    // Connections with Hello are not limited.
    let hello = NodeToServer::Hello {
        node_id: NodeId::from(""),
        proto_ver: spawn_proto::PROTO_VER,
        agent_ver: "0.0.0".into(),
        os: Os::current(),
        arch: Arch::current(),
        hw_fp: Digest::from([0; 32]),
    };
    let code = raw_attempt(relay.addr, &orchestrator, &hello).await;
    assert_eq!(code, u64::from(close::NOT_ENROLLED));
    relay.shutdown().await;
}

/// Relayed connections all come from the relay server's address, so the
/// per-source limit cannot hold a flood back; the global limit does.
#[tokio::test(flavor = "multi_thread")]
async fn enrolment_attempts_have_a_global_limit_too() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let mut config = RelayConfig::new(loopback());
    config.enroll_burst = NonZeroU32::new(100).unwrap();
    config.enroll_global_burst = NonZeroU32::new(3).unwrap();
    config.enroll_global_replenish = Duration::from_secs(3600);
    let relay = RunningRelay::with(&orchestrator, config, TestDirectory::with_token(TOKEN)).await;
    let bad = enroll_message(&format!("se_{}", "ff".repeat(32)));
    for _ in 0..3 {
        let code = raw_attempt(relay.addr, &orchestrator, &bad).await;
        assert_eq!(code, u64::from(close::ENROLL_REFUSED));
    }
    let code = raw_attempt(relay.addr, &orchestrator, &enroll_message(TOKEN)).await;
    assert_eq!(code, u64::from(close::UNAVAILABLE));
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_tries_each_address_and_enrols_from_a_token_file() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let directory = TestDirectory::with_token(TOKEN);
    let relay = RunningRelay::with(
        &orchestrator,
        RelayConfig::new(loopback()),
        Arc::clone(&directory),
    )
    .await;
    let state = tempfile::tempdir().unwrap();
    let key_file = state.path().join("node.key");
    let token_file = state.path().join("enroll.token");
    std::fs::write(
        &token_file,
        format!(
            "{TOKEN}
"
        ),
    )
    .unwrap();

    // The first address does not resolve; the agent must move on to the next.
    let mut config = fast_config(relay.addr, &orchestrator);
    config.orchestrator = format!("no-such-host.invalid:4433, {}", relay.addr);
    config.node_id_file = Some(host::node_id_file(&key_file));
    config.enroll_token_file = Some(token_file.clone());
    let agent = start_agent(config);
    let key = agent.identity.public_key();

    eventually("enrolled from the token file", || {
        directory.entry(&key).is_some()
    })
    .await;
    eventually("token file deleted", || !token_file.exists()).await;
    directory.set_state(&key, State::Active);
    eventually("connected", || relay.sessions.get(&key).is_some()).await;
    assert_eq!(agent.shutdown().await, Stop::Shutdown);
    relay.shutdown().await;
}

async fn run_job(
    sessions: &Sessions,
    node: &NodeId,
    command: &str,
    cancel_after: Option<Duration>,
) -> (String, Option<i32>) {
    let mut job = sessions
        .start_exec(
            node,
            ExecRequest {
                job_id: format!("j_{}", command.len()),
                command: command.into(),
                shell: Shell::Default,
                cwd: None,
                env: vec![("SPAWN_E2E".into(), "from-env".into())],
                timeout_s: 60,
            },
        )
        .await
        .unwrap();
    if let Some(after) = cancel_after {
        tokio::time::sleep(after).await;
        job.cancel().await;
    }
    let (mut stdout, mut code) = (Vec::new(), None);
    while let Some(event) = tokio::time::timeout(Duration::from_secs(30), job.next())
        .await
        .expect("job event timed out")
    {
        match event.unwrap() {
            JobEvent::Output {
                stream: OutputStream::Stdout,
                bytes,
            } => stdout.extend(bytes),
            JobEvent::Output { .. } => {}
            JobEvent::Exit { code: exit, .. } => code = Some(exit),
        }
    }
    (String::from_utf8_lossy(&stdout).into_owned(), code)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_runs_commands_and_cancels_them() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let relay = RunningRelay::start(&orchestrator, loopback()).await;
    let agent = start_agent(fast_config(relay.addr, &orchestrator));
    let key = agent.identity.public_key();
    eventually("connected", || relay.sessions.get(&key).is_some()).await;
    let node = relay.sessions.get(&key).unwrap().node_id;

    #[cfg(windows)]
    let (echo, sleep) = (
        "Write-Output \"ok $env:SPAWN_E2E\"; exit 4",
        "Start-Sleep -Seconds 60",
    );
    #[cfg(not(windows))]
    let (echo, sleep) = ("echo \"ok $SPAWN_E2E\"; exit 4", "sleep 60");

    let (stdout, code) = run_job(&relay.sessions, &node, echo, None).await;
    assert_eq!(stdout.trim(), "ok from-env");
    assert_eq!(code, Some(4));

    let started = Instant::now();
    let (_, code) = run_job(
        &relay.sessions,
        &node,
        sleep,
        Some(Duration::from_millis(1500)),
    )
    .await;
    assert_eq!(code, Some(-1), "a cancelled command reports -1");
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "cancel did not stop it"
    );

    agent.shutdown().await;
    relay.shutdown().await;
}
