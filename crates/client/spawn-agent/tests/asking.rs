//! Connecting by code, end to end in one process: a real control relay that
//! calls, a real agent, and a window on the real local channel (a named pipe
//! or a Unix socket). Only the public code directory is replaced, by a small
//! local one, so this runs without internet.
//!
//! Draft for the user's review (AGENT.md §3.3): "no access without Accept"
//! is proposed as a guard.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use spawn_agent::{AgentConfig, Status, Stop, console::end_access_at, start_over};
use spawn_core::{
    codes::{CodeDirectory, FindError},
    identity::{NodeIdentity, connect_code},
    ipc::{self, Address},
    net::Relays,
};
use spawn_orch_relay::{
    Admission, AskError, AskProgress, Caller, Denied, EnrollDenied, EnrollInfo, EnrolledNode,
    ExecRequest, HelloInfo, Introduction, NodeDirectory, Relay, RelayConfig, Sessions, Shell,
};
use spawn_proto::{
    NodeId, PublicKeyBytes,
    ipc::{AgentToWindow, ClientKind, DeskState, IPC_VER, LinkState, WindowToAgent},
    read_frame, write_frame,
};
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};

#[path = "common/codes.rs"]
mod codes;
use codes::code_directory;

// ---- a control machine ----------------------------------------------------

/// Its registry: who may connect, and under which id.
#[derive(Default)]
struct Nodes(Mutex<HashMap<PublicKeyBytes, Option<NodeId>>>);

impl NodeDirectory for Nodes {
    async fn admit(&self, key: PublicKeyBytes, _hello: HelloInfo) -> Result<Admission, Denied> {
        match self.0.lock().unwrap().get(&key) {
            Some(Some(node_id)) => Ok(Admission {
                node_id: node_id.clone(),
                display_name: "test".into(),
            }),
            Some(None) => Err(Denied::Revoked),
            None => Err(Denied::NotEnrolled),
        }
    }

    async fn enroll(
        &self,
        _key: PublicKeyBytes,
        _request: EnrollInfo,
    ) -> Result<EnrolledNode, EnrollDenied> {
        Err(EnrollDenied::Refused)
    }
}

struct Control {
    identity: NodeIdentity,
    addr: SocketAddr,
    nodes: Arc<Nodes>,
    sessions: Arc<Sessions>,
    caller: Caller,
    _stop: oneshot::Sender<()>,
}

fn free_udp_port() -> SocketAddr {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.local_addr().unwrap()
}

impl Control {
    async fn start(codes: &CodeDirectory) -> Self {
        let identity = NodeIdentity::generate().unwrap();
        let nodes = Arc::new(Nodes::default());
        // Another program can take the free port before the relay does.
        let mut tries = 0;
        let (addr, relay) = loop {
            let addr = free_udp_port();
            // On every address, as installed: it dials the computer's own.
            let mut config = RelayConfig::new(SocketAddr::from(([0, 0, 0, 0], addr.port())));
            config.codes = codes.clone();
            config.addresses = vec![addr.to_string()];
            match Relay::bind(&identity, config, Arc::clone(&nodes)).await {
                Ok(relay) => break (addr, relay),
                Err(err) => assert!(tries < 5, "no free port: {err}"),
            }
            tries += 1;
        };
        let (sessions, caller) = (relay.sessions(), relay.caller());
        let (stop, stopped) = oneshot::channel::<()>();
        tokio::spawn(relay.run(async {
            let _ = stopped.await;
        }));
        Self {
            identity,
            addr,
            nodes,
            sessions,
            caller,
            _stop: stop,
        }
    }

    fn key(&self) -> PublicKeyBytes {
        self.identity.public_key()
    }

    fn admit(&self, key: PublicKeyBytes, node_id: &str) {
        self.nodes
            .0
            .lock()
            .unwrap()
            .insert(key, Some(NodeId::from(node_id)));
    }

    fn remove(&self, key: PublicKeyBytes, node_id: &str) {
        self.nodes.0.lock().unwrap().insert(key, None);
        self.sessions.revoke(&NodeId::from(node_id));
    }

    /// Calls as the dashboard does; registers the computer if it accepts.
    fn call(&self, who: &str, code: &str, node_id: &str) -> JoinHandle<Result<(), AskError>> {
        let caller = self.caller.clone();
        let nodes = Arc::clone(&self.nodes);
        let (code, node_id) = (code.to_owned(), NodeId::from(node_id));
        let from = Introduction {
            who: who.to_owned(),
            machine: "ALEX-PC".into(),
        };
        tokio::spawn(async move {
            let accepted = caller.ask(&code, None, from, |_: AskProgress| {}).await?;
            nodes
                .0
                .lock()
                .unwrap()
                .insert(accepted.public_key, Some(node_id.clone()));
            accepted.joined(node_id).await
        })
    }

    fn connected(&self, key: &PublicKeyBytes) -> bool {
        self.sessions.get(key).is_some()
    }
}

// ---- the computer ---------------------------------------------------------

struct Computer {
    identity: Arc<NodeIdentity>,
    address: Address,
    status: watch::Receiver<Status>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<Stop>,
}

fn settings(dir: &Path, home: &Control, codes: &CodeDirectory) -> AgentConfig {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let mut config = AgentConfig::new(home.key(), home.addr.to_string(), dir.join("node.key"));
    config.relays = Relays::Disabled;
    config.codes = codes.clone();
    config.node_id_file = Some(dir.join("node.id"));
    config.enroll_token_file = Some(dir.join("enroll.token"));
    config.heartbeat = Duration::from_millis(100);
    config.backoff_min = Duration::from_millis(50);
    config.backoff_max = Duration::from_millis(200);
    let name = format!(
        "spawn-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    config.window = Some(if cfg!(windows) {
        Address::custom(&name)
    } else {
        Address::custom(&dir.join(name).display().to_string())
    });
    config
}

impl Computer {
    fn start(config: AgentConfig) -> Self {
        let (identity, _) = NodeIdentity::load_or_create(&config.key_file).unwrap();
        let identity = Arc::new(identity);
        let address = config.window.clone().unwrap();
        let (status_tx, status) = watch::channel(Status::default());
        let (stop, stopped) = oneshot::channel::<()>();
        let run = spawn_agent::run(config, Arc::clone(&identity), status_tx, async {
            let _ = stopped.await;
        });
        let task = tokio::spawn(async move { run.await.unwrap() });
        Self {
            identity,
            address,
            status,
            stop,
            task,
        }
    }

    fn key(&self) -> PublicKeyBytes {
        self.identity.public_key()
    }

    fn code(&self) -> String {
        connect_code(&self.key())
    }

    async fn window(&self, kind: ClientKind) -> Window {
        Window::open(&self.address, kind).await
    }

    async fn shutdown(self) -> Stop {
        let _ = self.stop.send(());
        self.task.await.unwrap()
    }
}

struct Window {
    stream: Box<dyn ipc::Stream>,
    state: DeskState,
}

impl Window {
    async fn open(address: &Address, kind: ClientKind) -> Self {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut stream = loop {
            match ipc::connect(address).await {
                Ok(stream) => break stream,
                Err(err) => assert!(Instant::now() < deadline, "no channel: {err}"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let hello = WindowToAgent::Hello {
            ipc_ver: IPC_VER,
            kind,
        };
        write_frame(&mut stream, &hello).await.unwrap();
        let mut window = Self {
            stream,
            state: DeskState::default(),
        };
        window
            .until("the first state", |state| !state.code.is_empty())
            .await;
        window
    }

    async fn say(&mut self, message: WindowToAgent) {
        write_frame(&mut self.stream, &message).await.unwrap();
    }

    async fn next(&mut self) -> Option<AgentToWindow> {
        tokio::time::timeout(Duration::from_secs(20), read_frame(&mut self.stream))
            .await
            .expect("the agent said nothing")
            .unwrap()
    }

    /// Reads states until one fits.
    async fn until(&mut self, what: &str, fits: impl Fn(&DeskState) -> bool) -> &DeskState {
        while !fits(&self.state) {
            match self.next().await {
                Some(AgentToWindow::State(state)) => self.state = state,
                other => panic!("waiting for {what}: {other:?}"),
            }
        }
        &self.state
    }

    async fn asked(&mut self) -> spawn_proto::ipc::AskState {
        let state = self.until("a question", |state| state.ask.is_some()).await;
        state.ask.clone().unwrap()
    }

    async fn answer(&mut self, accept: bool) {
        let request_id = self.asked().await.request_id;
        self.say(WindowToAgent::Answer { request_id, accept }).await;
    }
}

fn link(state: &DeskState, control: &Control) -> Option<LinkState> {
    let key = control.key();
    let found = state.controls.iter().find(|other| other.key == key);
    found.map(|control| control.link)
}

async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Calls until the computer is findable: it publishes its code as it starts.
async fn wait_until_found(control: &Control, computer: &Computer) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while let Err(AskError::Find(err)) = control
        .call("probe", &computer.code(), "n_probe")
        .await
        .unwrap()
    {
        assert_eq!(err, FindError::Unknown);
        assert!(Instant::now() < deadline, "the code was never published");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    control.nodes.0.lock().unwrap().clear();
}

// ---- the tests ------------------------------------------------------------

/// The public client download: no control machine at all, only the code.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_belongs_to_nobody_is_reached_by_its_code() {
    let codes = code_directory().await;
    let alex = Control::start(&codes).await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = settings(dir.path(), &alex, &codes);
    config.orchestrator_key = None;
    config.orchestrator = String::new();
    let computer = Computer::start(config.clone());
    let key = computer.key();
    wait_until_found(&alex, &computer).await;

    let mut window = computer.window(ClientKind::Window).await;
    assert!(window.state.controls.is_empty(), "nobody has access");
    let call = alex.call("alex", &computer.code(), "n_alex");
    window.asked().await;
    assert!(!alex.connected(&key));
    window.answer(false).await;
    assert!(call.await.unwrap().is_err());
    assert!(!alex.connected(&key));

    let call = alex.call("alex", &computer.code(), "n_alex");
    window
        .until("the first question to go", |state| state.ask.is_none())
        .await;
    window.answer(true).await;
    call.await.unwrap().unwrap();
    eventually("connected", || alex.connected(&key)).await;

    // It lasts over a restart, like any other access.
    drop(window);
    assert_eq!(computer.shutdown().await, Stop::Shutdown);
    let computer = Computer::start(config);
    eventually("reconnected", || alex.connected(&key)).await;
    computer.shutdown().await;
}

/// The whole story: a control machine this computer has never heard of, the
/// code, one click, and access that lasts until the person ends it.
#[tokio::test(flavor = "multi_thread")]
async fn a_code_and_one_accept_give_access_until_the_person_ends_it() {
    let codes = code_directory().await;
    let (home, alex) = (Control::start(&codes).await, Control::start(&codes).await);
    let dir = tempfile::tempdir().unwrap();
    let config = settings(dir.path(), &home, &codes);
    let computer = Computer::start(config.clone());
    let key = computer.key();
    home.admit(key, "n_home");
    wait_until_found(&alex, &computer).await;

    let mut window = computer.window(ClientKind::Window).await;
    assert_eq!(window.state.code, computer.code());
    assert!(window.state.by_code);
    let call = alex.call("alex", &computer.code(), "n_alex");
    let ask = window.asked().await;
    assert_eq!(
        (ask.who.as_str(), ask.machine.as_str()),
        ("alex", "ALEX-PC")
    );
    assert_eq!(ask.number, connect_code(&alex.key()));
    assert_eq!(ask.number, alex.caller.number());
    assert!(ask.seconds_left > 100);
    // Nothing happens until the person answers.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!alex.connected(&key) && !call.is_finished());

    window.answer(true).await;
    call.await.unwrap().unwrap();
    window
        .until("connected", |state| {
            state.ask.is_none() && link(state, &alex) == Some(LinkState::Connected)
        })
        .await;
    assert!(alex.connected(&key));
    let shown = window.state.controls.iter().find(|c| c.key == alex.key());
    assert_eq!(shown.unwrap().who, "alex");
    // The control machine of the setup file is untouched.
    window
        .until("home connected", |state| {
            link(state, &home) == Some(LinkState::Connected)
        })
        .await;

    // Calling again needs no second click.
    alex.call("alex", &computer.code(), "n_alex")
        .await
        .unwrap()
        .unwrap();

    // Access lasts over a restart of the computer.
    drop(window);
    assert_eq!(computer.shutdown().await, Stop::Shutdown);
    eventually("both connections end", || {
        !alex.connected(&key) && !home.connected(&key)
    })
    .await;
    let computer = Computer::start(config.clone());
    assert_eq!(computer.key(), key);
    eventually("reconnected by itself", || alex.connected(&key)).await;

    // The person ends it: what is running stops, and it stays ended.
    let mut window = computer.window(ClientKind::Window).await;
    let sleep = if cfg!(windows) {
        "Start-Sleep -Seconds 60"
    } else {
        "sleep 60"
    };
    let mut job = alex
        .sessions
        .start_exec(
            &NodeId::from("n_alex"),
            ExecRequest {
                job_id: "j_1".into(),
                command: sleep.into(),
                shell: Shell::Default,
                cwd: None,
                env: Vec::new(),
                timeout_s: 60,
            },
        )
        .await
        .unwrap();
    window
        .until("a running command", |state| {
            state.controls.iter().any(|control| control.running == 1)
        })
        .await;
    window
        .say(WindowToAgent::Disconnect {
            control: alex.key(),
        })
        .await;
    window
        .until("gone from the list", |state| link(state, &alex).is_none())
        .await;
    eventually("the connection is closed", || !alex.connected(&key)).await;
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = job.next().await {
            if event.is_err() {
                break;
            }
        }
    });
    ended.await.expect("the command went on");
    assert_eq!(computer.shutdown().await, Stop::Shutdown);

    let computer = Computer::start(config);
    let mut window = computer.window(ClientKind::Window).await;
    eventually("home reconnects", || home.connected(&key)).await;
    assert!(!alex.connected(&key));
    assert_eq!(link(&window.state, &alex), None);
    // They have to ask again.
    let call = alex.call("alex", &computer.code(), "n_alex");
    window.answer(false).await;
    assert_eq!(call.await.unwrap(), Err(AskError::Declined));
    assert!(!alex.connected(&key));
}

/// `spawn-agent end-access`, for computers without a Spawn window: one of
/// them, then everyone. What they run stops, and it stays ended.
#[tokio::test(flavor = "multi_thread")]
async fn access_can_be_ended_from_a_terminal() {
    let codes = code_directory().await;
    let (home, alex) = (Control::start(&codes).await, Control::start(&codes).await);
    let dir = tempfile::tempdir().unwrap();
    let config = settings(dir.path(), &home, &codes);
    std::fs::write(dir.path().join("node.id"), "n_home\n").unwrap();
    let computer = Computer::start(config.clone());
    let (key, address) = (computer.key(), computer.address.clone());
    wait_until_found(&alex, &computer).await;
    home.admit(key, "n_home");
    let let_alex_in = async || {
        let mut window = computer.window(ClientKind::Console).await;
        let call = alex.call("alex", &computer.code(), "n_alex");
        window.answer(true).await;
        call.await.unwrap().unwrap();
        eventually("both connected", || {
            alex.connected(&key) && home.connected(&key)
        })
        .await;
    };
    let_alex_in().await;

    let wrong = end_access_at(&address, Some("000 000 000")).await;
    assert!(wrong.unwrap_err().contains("nothing changed"));
    assert!(alex.connected(&key) && home.connected(&key));

    // Only alex, by the number their screen shows.
    let ended = end_access_at(&address, Some(&connect_code(&alex.key())))
        .await
        .unwrap();
    assert!(ended.contains("alex on ALEX-PC"), "{ended}");
    eventually("alex is out", || !alex.connected(&key)).await;
    assert!(home.connected(&key), "the other one stays");

    // Everyone, while a command is writing to a file.
    let_alex_in().await;
    let ticks = dir.path().join("ticks");
    let command = if cfg!(windows) {
        format!(
            "while ($true) {{ Add-Content '{}' x; Start-Sleep -Milliseconds 100 }}",
            ticks.display()
        )
    } else {
        // In a child of the shell, which has to stop too.
        format!(
            "(while true; do echo x >> '{}'; sleep 0.1; done) & wait",
            ticks.display()
        )
    };
    let _job = alex
        .sessions
        .start_exec(
            &NodeId::from("n_alex"),
            ExecRequest {
                job_id: "j_1".into(),
                command,
                shell: Shell::Default,
                cwd: None,
                env: Vec::new(),
                timeout_s: 60,
            },
        )
        .await
        .unwrap();
    let size = || std::fs::metadata(&ticks).map_or(0, |meta| meta.len());
    eventually("the command runs", || size() > 0).await;
    let ended = end_access_at(&address, None).await.unwrap();
    assert!(
        ended.contains("alex on ALEX-PC") && ended.contains("Your support team"),
        "{ended}"
    );
    eventually("everyone is out", || {
        !alex.connected(&key) && !home.connected(&key)
    })
    .await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let before = size();
        tokio::time::sleep(Duration::from_secs(1)).await;
        if size() == before {
            break;
        }
        assert!(Instant::now() < deadline, "the command went on");
    }
    let nobody = end_access_at(&address, None).await.unwrap();
    assert!(nobody.contains("Nobody has access"), "{nobody}");
    computer.shutdown().await;

    // A restart lets nobody back in.
    let computer = Computer::start(config);
    let _window = computer.window(ClientKind::Console).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!alex.connected(&key) && !home.connected(&key));
}

/// Every way of not accepting leaves no access and nothing on disk.
#[tokio::test(flavor = "multi_thread")]
async fn without_accept_there_is_no_access() {
    let codes = code_directory().await;
    let (home, alex) = (Control::start(&codes).await, Control::start(&codes).await);
    let dir = tempfile::tempdir().unwrap();
    let mut config = settings(dir.path(), &home, &codes);
    config.answer_time = Duration::from_millis(1500);
    let computer = Computer::start(config);
    let (key, code) = (computer.key(), computer.code());
    home.admit(key, "n_home");
    // Whoever it would let in is registered: only Accept is missing.
    let refused = |outcome: Result<(), AskError>, expected: AskError| {
        assert_eq!(outcome, Err(expected));
        assert!(!alex.connected(&key));
        assert!(!dir.path().join("controls").exists());
    };

    wait_until_found(&alex, &computer).await;
    let call = alex.call("alex", &code, "n_alex").await.unwrap();
    refused(call, AskError::NobodyThere);

    let mut window = computer.window(ClientKind::Window).await;
    let call = alex.call("alex", &code, "n_alex");
    window.answer(false).await;
    refused(call.await.unwrap(), AskError::Declined);

    let call = alex.call("alex", &code, "n_alex");
    window.until("no question", |s| s.ask.is_none()).await;
    window.asked().await;
    refused(call.await.unwrap(), AskError::NoAnswer);
    window.until("it is gone", |s| s.ask.is_none()).await;

    // Two at once: the second is told to wait.
    let kim = Control::start(&codes).await;
    let call = alex.call("alex", &code, "n_alex");
    window.asked().await;
    let second = kim.call("kim", &code, "n_kim").await.unwrap();
    refused(second, AskError::Busy);
    // Hanging up takes the question away; a late answer to it is nothing.
    let request_id = window.asked().await.request_id;
    call.abort();
    window.until("withdrawn", |s| s.ask.is_none()).await;
    window
        .say(WindowToAgent::Answer {
            request_id,
            accept: true,
        })
        .await;

    // Being known to the control machine is not access either.
    alex.admit(key, "n_alex");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!alex.connected(&key));
    assert!(!dir.path().join("controls").exists());

    // Enough questions for now.
    let mut calls = 0;
    loop {
        let call = alex.call("alex", &code, "n_alex");
        let answered = tokio::time::timeout(Duration::from_secs(10), call)
            .await
            .unwrap()
            .unwrap();
        if answered == Err(AskError::Busy) {
            break;
        }
        assert_eq!(answered, Err(AskError::NoAnswer));
        calls += 1;
        assert!(calls < 10, "questions are not limited");
    }
    assert!(home.connected(&key) && computer.status.borrow().connected);
}

/// The control machine of the setup file can be shut out too, and let in
/// again by the person or by asking.
#[tokio::test(flavor = "multi_thread")]
async fn the_first_control_machine_can_be_turned_off_and_on() {
    let codes = code_directory().await;
    let home = Control::start(&codes).await;
    let dir = tempfile::tempdir().unwrap();
    let config = settings(dir.path(), &home, &codes);
    std::fs::write(dir.path().join("node.id"), "n_home\n").unwrap();
    let computer = Computer::start(config.clone());
    let key = computer.key();
    home.admit(key, "n_home");
    let control = home.key();
    let mut window = computer.window(ClientKind::Window).await;
    let is = |link_state| {
        let home = &home;
        move |state: &DeskState| link(state, home) == Some(link_state)
    };
    window.until("connected", is(LinkState::Connected)).await;
    window.say(WindowToAgent::Disconnect { control }).await;
    window.until("off", is(LinkState::Off)).await;
    eventually("closed", || !home.connected(&key)).await;
    drop(window);
    computer.shutdown().await;

    let computer = Computer::start(config);
    let mut window = computer.window(ClientKind::Window).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!home.connected(&key), "it must stay off after a restart");
    assert_eq!(link(&window.state, &home), Some(LinkState::Off));
    window.say(WindowToAgent::Reconnect { control }).await;
    window.until("on again", is(LinkState::Connected)).await;

    window.say(WindowToAgent::Disconnect { control }).await;
    window.until("off", is(LinkState::Off)).await;
    let call = home.call("alex", &computer.code(), "n_home");
    window.answer(true).await;
    call.await.unwrap().unwrap();
    window.until("on by asking", is(LinkState::Connected)).await;

    // Removed over there: the computer stays findable for others.
    home.remove(key, "n_home");
    window.until("removed", is(LinkState::Removed)).await;
    assert!(!computer.task.is_finished());
}

/// With connecting by code off, being removed still stops the agent, as it
/// did before there were windows.
#[tokio::test(flavor = "multi_thread")]
async fn removal_stops_an_agent_nobody_can_ask() {
    let home = Control::start(&CodeDirectory::Off).await;
    let dir = tempfile::tempdir().unwrap();
    let config = settings(dir.path(), &home, &CodeDirectory::Off);
    let computer = Computer::start(config);
    let key = computer.key();
    home.admit(key, "n_home");
    eventually("connected", || home.connected(&key)).await;
    home.remove(key, "n_home");
    let stop = tokio::time::timeout(Duration::from_secs(10), computer.task).await;
    assert_eq!(stop.unwrap().unwrap(), Stop::Revoked);
}

/// A new code ends everyone's access; the old code leads nowhere useful.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_code_ends_all_access() {
    let codes = code_directory().await;
    let (home, alex) = (Control::start(&codes).await, Control::start(&codes).await);
    let dir = tempfile::tempdir().unwrap();
    let config = settings(dir.path(), &home, &codes);
    let computer = Computer::start(config.clone());
    let (old, old_code) = (computer.key(), computer.code());
    home.admit(old, "n_home");
    wait_until_found(&alex, &computer).await;
    home.admit(old, "n_home");
    let mut window = computer.window(ClientKind::Window).await;
    let call = alex.call("alex", &old_code, "n_alex");
    window.answer(true).await;
    call.await.unwrap().unwrap();
    eventually("connected", || alex.connected(&old)).await;

    window.say(WindowToAgent::NewCode).await;
    let stop = tokio::time::timeout(Duration::from_secs(10), computer.task).await;
    assert_eq!(stop.unwrap().unwrap(), Stop::NewCode);
    start_over(&config.key_file).unwrap();
    eventually("everyone is out", || {
        !alex.connected(&old) && !home.connected(&old)
    })
    .await;

    let computer = Computer::start(config);
    assert_ne!(computer.key(), old);
    // Before a window is open, or the probing would ring.
    wait_until_found(&alex, &computer).await;
    let mut window = computer.window(ClientKind::Window).await;
    assert_ne!(window.state.code, old_code);
    assert!(window.state.controls.is_empty(), "nobody has access");
    // Even the first control machine asks like everyone else now.
    let call = home.call("home", &computer.code(), "n_home2");
    window.answer(true).await;
    call.await.unwrap().unwrap();
    eventually("home is back", || home.connected(&computer.key())).await;
    assert!(!alex.connected(&computer.key()));
}

/// The icon opens a window when a question comes and none is open; a second
/// window takes the place of the first.
#[tokio::test(flavor = "multi_thread")]
async fn windows_know_about_each_other() {
    let codes = code_directory().await;
    let (home, alex) = (Control::start(&codes).await, Control::start(&codes).await);
    let dir = tempfile::tempdir().unwrap();
    let computer = Computer::start(settings(dir.path(), &home, &codes));
    wait_until_found(&alex, &computer).await;
    let mut icon = computer.window(ClientKind::Icon).await;
    let _call = alex.call("alex", &computer.code(), "n_alex");
    assert_eq!(icon.asked().await.who, "alex");
    assert_eq!(icon.state.windows, 0);
    let mut first = computer.window(ClientKind::Window).await;
    icon.until("one window", |state| state.windows == 1).await;
    let _second = computer.window(ClientKind::Window).await;
    let replaced = loop {
        match first.next().await {
            Some(AgentToWindow::State(_)) => {}
            other => break other,
        }
    };
    assert_eq!(replaced, Some(AgentToWindow::Replaced));
    icon.until("still one", |state| state.windows == 1).await;

    // A window from another version is told so.
    let mut stream = ipc::connect(&computer.address).await.unwrap();
    let hello = WindowToAgent::Hello {
        ipc_ver: IPC_VER + 1,
        kind: ClientKind::Window,
    };
    write_frame(&mut stream, &hello).await.unwrap();
    let answer: Option<AgentToWindow> = read_frame(&mut stream).await.unwrap();
    assert_eq!(answer, Some(AgentToWindow::Outdated));
}
