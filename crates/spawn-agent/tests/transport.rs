//! Agent ⇄ relay over real QUIC on loopback (S2 exit criteria, in-process).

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

use spawn_agent::{AgentConfig, Status, Stop};
use spawn_core::{identity::NodeIdentity, tls};
use spawn_orch_relay::{Relay, RelayConfig, Sessions};
use spawn_proto::{Arch, Digest, NodeId, NodeToServer, Os, close, write_frame};
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};

struct RunningRelay {
    addr: SocketAddr,
    sessions: Arc<Sessions>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl RunningRelay {
    fn start(identity: &NodeIdentity, listen: SocketAddr) -> Self {
        let relay = Relay::bind(identity, RelayConfig::new(listen)).unwrap();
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
        orchestrator.to_string(),
        pin.fingerprint(),
        PathBuf::from("unused-in-tests"),
    );
    config.heartbeat = Duration::from_millis(100);
    config.backoff_min = Duration::from_millis(50);
    config.backoff_max = Duration::from_millis(200);
    config
}

fn start_agent(config: AgentConfig) -> RunningAgent {
    let identity = Arc::new(NodeIdentity::generate().unwrap());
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
    let relay = RunningRelay::start(&orchestrator, loopback());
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
    let relay = RunningRelay::start(&orchestrator, loopback());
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
    let relay = RunningRelay::start(&orchestrator, loopback());

    let client = NodeIdentity::generate().unwrap();
    let mut endpoint = quinn::Endpoint::client(loopback()).unwrap();
    endpoint.set_default_client_config(
        tls::client_config(&client, orchestrator.fingerprint()).unwrap(),
    );
    let connection = endpoint
        .connect(relay.addr, tls::SERVER_NAME)
        .unwrap()
        .await
        .unwrap();
    let (mut send, _recv) = connection.open_bi().await.unwrap();
    let hello = NodeToServer::Hello {
        node_id: NodeId::from(""),
        proto_ver: 99,
        agent_ver: "9.9.9".into(),
        os: Os::current(),
        arch: Arch::current(),
        hw_fp: Digest::from([0; 32]),
    };
    write_frame(&mut send, &hello).await.unwrap();

    match connection.closed().await {
        quinn::ConnectionError::ApplicationClosed(reason) => {
            assert_eq!(
                reason.error_code.into_inner(),
                u64::from(close::UNSUPPORTED_VERSION)
            );
        }
        other => panic!("expected an application close, got {other}"),
    }
    assert!(relay.sessions.is_empty());
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_reconnects_after_orchestrator_restart() {
    let orchestrator = NodeIdentity::generate().unwrap();
    let first = RunningRelay::start(&orchestrator, loopback());
    let addr = first.addr;
    let agent = start_agent(fast_config(addr, &orchestrator));
    let key = agent.identity.public_key();

    eventually("first connection", || first.sessions.get(&key).is_some()).await;
    first.shutdown().await;
    eventually("agent notices the restart", || {
        !agent.status.borrow().connected
    })
    .await;

    let second = RunningRelay::start(&orchestrator, addr);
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
