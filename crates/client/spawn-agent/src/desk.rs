//! The desk: who has access to this computer, decided by the person at it.
//! HUMAN-EYES PATH (authorization).
//!
//! One task owns all of it: the control machines with access (each with its
//! own [`link`]), the question on the screen, and the windows that show it.
//! Everything else sends it [`Event`]s.
//!
//! The rules:
//! - A control machine gets access only by the setup file an administrator
//!   ran, or by a person here accepting its question. The public client
//!   setup file names no control machine, so there only the second way is
//!   left. A person here may also join a server by its number, which then
//!   has access as soon as somebody on it approves this computer.
//! - **Accepting, joining a server and getting a new code need an
//!   administrator**: access
//!   means commands with full rights. Declining and ending access are open
//!   to anyone signed in at the computer.
//! - One question at a time, and only a few in ten minutes.
//! - **Seeing the screen** is asked for every time, of whoever is in front
//!   of it, and one control machine sees it at a time. They need not be an
//!   administrator: who asks can run commands here already.
//! - An administrator can **always allow** one control machine: it then sees
//!   and controls the screen without asking, also while nobody is there. It
//!   lasts until anyone here takes it back or ends its access, and never
//!   covers anybody else.
//! - Ending access closes the connection, which stops what is running, and
//!   lasts until someone here allows it again.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::Duration,
};

use spawn_core::{
    codes::CodeBeacon,
    identity::{NodeIdentity, connect_code},
    ipc::Address,
    net::{self, Endpoint, Relays},
    update::{Release, UpdateError},
};
use spawn_proto::{
    Arch, AskToControl, NodeId, Os, PublicKeyBytes, RequestId, Ticket, TicketProblem, ToTickets,
    close,
    ipc::{
        AgentToWindow, AskState, ClientKind, ControlState, DeskState, Help, Helper, JoinProblem,
        JoinStage, Joining, LinkState, ScreenAnswer, ScreenAsk, Update, UpdateProblem, UpdateStage,
        WindowToAgent,
    },
    screen::ScreenProblem,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval, sleep_until, timeout},
};

use crate::{
    ask::{self, Ask},
    config::AgentConfig,
    controls::{Control, MAX_ACCEPTED, Store},
    host,
    ipc::{self, Caller},
    screen::{self, Screens, Verdict},
    server,
    tickets::{self, Line},
    transport::{Status, Stop, link},
    updates,
};

/// Unanswered or declined questions allowed in [`ASK_WINDOW`]; accepting one
/// starts the count again.
const MAX_ASKS: usize = 6;
const ASK_WINDOW: Duration = Duration::from_secs(10 * 60);
/// How long the question about the screen stays there.
const SCREEN_ANSWER: Duration = Duration::from_secs(60);
/// How often the internet connection is looked at (no traffic).
const ONLINE_CHECK: Duration = Duration::from_secs(3);
/// How often tickets are looked at while someone reads them, and while a
/// window or the icon is only there.
const LOOK_OFTEN: Duration = Duration::from_secs(4);
const LOOK_SELDOM: Duration = Duration::from_secs(60);
/// Time the connections have to close at shutdown.
const CLOSING: Duration = Duration::from_secs(2);

/// Identifies a connected window.
pub(crate) type ClientId = u64;

/// What happened.
#[derive(Debug)]
pub(crate) enum Event {
    /// A window connected and said what it is.
    Opened {
        client: ClientId,
        kind: ClientKind,
        caller: Caller,
        out: mpsc::Sender<AgentToWindow>,
    },
    /// The person did something in a window.
    Said(ClientId, WindowToAgent),
    /// A window closed.
    Closed(ClientId),
    /// A control machine asks for access.
    Ask(Ask),
    /// It hung up.
    Withdrawn(RequestId),
    /// It was accepted and has registered this computer.
    Joined {
        id: RequestId,
        node_id: NodeId,
        /// Told once the access is saved.
        saved: oneshot::Sender<()>,
    },
    /// A control machine with access would like to see the screen.
    Screen(screen::Ask),
    /// It does not any more, or has stopped to see it.
    ScreenOver(RequestId),
    /// Trying to join a server ended.
    Server {
        attempt: u32,
        joined: Result<Control, JoinProblem>,
    },
    /// An answer about this computer's tickets.
    Tickets {
        /// Who gave it.
        from: PublicKeyBytes,
        /// The message it answers; 0 only looked.
        attempt: u32,
        answer: Result<Vec<Ticket>, TicketProblem>,
    },
    /// A look for a new version is over.
    Looked(Result<Option<Release>, UpdateError>),
    /// An update runs now, or did not work.
    Updating(Result<(), UpdateProblem>),
    /// A link's connection changed.
    Link {
        key: PublicKeyBytes,
        run: u64,
        status: Status,
    },
}

struct Client {
    kind: ClientKind,
    caller: Caller,
    out: mpsc::Sender<AgentToWindow>,
    /// The last state sent, without its countdown.
    shown: Option<DeskState>,
}

/// A running [`link`].
struct Running {
    run: u64,
    stop: oneshot::Sender<u32>,
    status: Status,
}

/// The question on the screen.
struct Asking {
    ask: Ask,
    until: Instant,
}

/// Somebody and the screen.
struct Watching {
    ask: screen::Ask,
    /// Until when the person can answer; `None` once they allowed it.
    until: Option<Instant>,
}

/// The control machine of the setup file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Home {
    /// The setup file named none (the public client setup).
    None,
    On,
    /// A person here ended its access.
    Off,
    /// It refused or removed this computer.
    Removed(Stop),
}

struct Desk {
    endpoint: Endpoint,
    config: AgentConfig,
    identity: Arc<NodeIdentity>,
    store: Store,
    events: mpsc::Sender<Event>,
    /// Mirrors the home link, for [`crate::run`]'s caller.
    home_status: watch::Sender<Status>,

    by_code: bool,
    online: bool,
    home: Home,
    accepted: Vec<Control>,
    links: HashMap<PublicKeyBytes, Running>,
    tasks: JoinSet<(PublicKeyBytes, u64, Stop)>,
    runs: u64,

    asking: Option<Asking>,
    /// When recent questions were shown.
    asked: VecDeque<Instant>,
    /// Who asks to see the screen, or sees it.
    watching: Option<Watching>,
    /// When questions about the screen were shown and not allowed.
    screen_asked: VecDeque<Instant>,
    /// The home control machine sees the screen without asking. For the
    /// others, [`Control::always`] says so.
    home_always: bool,
    /// Accepted questions whose control machine has not registered us yet.
    grants: HashMap<RequestId, Control>,
    clients: HashMap<ClientId, Client>,
    joining: Joining,
    help: Help,
    /// Who the tickets shown belong to.
    helper: Option<PublicKeyBytes>,
    /// When they were last asked for; a request is on its way until then.
    looked: Option<Instant>,
    looking: bool,
    /// A connection that does not know tickets is not asked again.
    too_old: Option<Line>,
    /// Windows whose person looks at the tickets.
    reading: HashSet<ClientId>,
    update: Update,
    /// The release that can be installed.
    release: Option<Release>,
    /// When to look for a new version next.
    look_at: Instant,
    looking_for_update: bool,
    /// When setup started: by now this agent should be gone.
    installing: Option<Instant>,
}

/// Runs the desk until `shutdown`, a new code, or (only if nobody can
/// connect any more) the home control machine removing this computer.
pub(crate) async fn run(
    endpoint: &Endpoint,
    config: AgentConfig,
    address: Address,
    identity: Arc<NodeIdentity>,
    home_status: watch::Sender<Status>,
    shutdown: impl Future<Output = ()>,
) -> Stop {
    let (events, mut inbox) = mpsc::channel(64);
    let beacon = CodeBeacon::start(endpoint, &identity.public_key(), &config.codes)
        .inspect_err(|err| tracing::error!(%err, "this computer cannot be found by its code"))
        .ok()
        .flatten();
    let mut desk = Desk::new(
        endpoint.clone(),
        config,
        identity,
        home_status,
        events.clone(),
        beacon.is_some(),
    );
    // Dropped (and so stopped) with this function.
    let mut helpers = JoinSet::new();
    helpers.spawn(ipc::serve(address, events.clone()));
    helpers.spawn(ask::listen(endpoint.clone(), events));

    if desk.home == Home::On {
        desk.start_home();
    }
    for control in desk.accepted.clone() {
        desk.start(&control);
    }

    let mut online = interval(ONLINE_CHECK);
    online.set_missed_tick_behavior(MissedTickBehavior::Delay);
    tokio::pin!(shutdown);
    loop {
        let until = desk.asking.as_ref().map(|asking| asking.until);
        let screen_until = desk.watching.as_ref().and_then(|watching| watching.until);
        let stop = tokio::select! {
            () = &mut shutdown => Some(Stop::Shutdown),
            Some(event) = inbox.recv() => desk.handle(event),
            Some(ended) = desk.tasks.join_next(), if !desk.tasks.is_empty() => {
                ended.ok().and_then(|(key, run, stop)| desk.link_ended(&key, run, stop))
            }
            () = sleep_until(until.unwrap_or_else(Instant::now)), if until.is_some() => {
                desk.answer(AskToControl::NoAnswer);
                None
            }
            () = sleep_until(screen_until.unwrap_or_else(Instant::now)),
                if screen_until.is_some() =>
            {
                desk.refuse_screen(ScreenProblem::NoAnswer);
                None
            }
            _ = online.tick() => None,
        };
        if let Some(stop) = stop {
            // Someone who asked for a new code ended everyone's access.
            let code = if stop == Stop::NewCode {
                close::DISMISSED
            } else {
                close::NORMAL
            };
            desk.close(code).await;
            return stop;
        }
        desk.online = desk.is_online();
        desk.look_after_help();
        desk.look_after_updates();
        desk.show();
    }
}

impl Desk {
    fn new(
        endpoint: Endpoint,
        config: AgentConfig,
        identity: Arc<NodeIdentity>,
        home_status: watch::Sender<Status>,
        events: mpsc::Sender<Event>,
        by_code: bool,
    ) -> Self {
        let store = Store::beside(&config.key_file);
        let home = if config.orchestrator_key.is_none() {
            Home::None
        } else if store.home_is_off() {
            Home::Off
        } else {
            Home::On
        };
        if let Err(err) = store.take_over_old_setting(home == Home::On) {
            tracing::error!(%err, "cannot take over who sees the screen without asking");
        }
        let update = Update {
            stage: if config.updates.is_some() {
                UpdateStage::Idle
            } else {
                UpdateStage::Off
            },
            ..Update::default()
        };
        if config.updates.is_some() {
            // The setup file that installed this version.
            let _ = std::fs::remove_dir_all(updates::folder(&config.key_file));
        }
        Self {
            endpoint,
            home,
            accepted: store.load(),
            watching: None,
            screen_asked: VecDeque::new(),
            home_always: home == Home::On && store.home_is_always(),
            by_code,
            online: config.relays == Relays::Disabled,
            config,
            identity,
            store,
            events,
            home_status,
            links: HashMap::new(),
            tasks: JoinSet::new(),
            runs: 0,
            asking: None,
            asked: VecDeque::new(),
            grants: HashMap::new(),
            clients: HashMap::new(),
            joining: Joining::default(),
            help: Help::default(),
            helper: None,
            looked: None,
            looking: false,
            too_old: None,
            reading: HashSet::new(),
            update,
            release: None,
            look_at: Instant::now() + updates::FIRST_LOOK,
            looking_for_update: false,
            installing: None,
        }
    }

    fn is_home(&self, key: &PublicKeyBytes) -> bool {
        self.config.orchestrator_key.as_ref() == Some(key)
    }

    fn is_online(&self) -> bool {
        self.config.relays == Relays::Disabled
            || net::has_relay(&self.endpoint)
            || self.links.values().any(|link| link.status.connected)
    }

    // ---- links ----------------------------------------------------------

    fn start_home(&mut self) {
        if let Some(key) = self.config.orchestrator_key {
            self.start_link(key, self.config.clone());
        }
    }

    fn start(&mut self, control: &Control) {
        let mut config = self.config.clone();
        config.orchestrator = control.addresses.join(",");
        config.node_id = control.node_id.clone();
        config.node_id_file = None;
        config.enroll_token = None;
        config.enroll_token_file = None;
        // Only says where to find it: the endpoint's own relays stay.
        config.relays = match (&control.relay, &self.config.relays) {
            (Some(url), _) => Relays::Custom(vec![url.clone()]),
            (None, Relays::Disabled) => Relays::Disabled,
            (None, _) => Relays::Public,
        };
        self.start_link(control.key, config);
    }

    fn start_link(&mut self, key: PublicKeyBytes, config: AgentConfig) {
        self.stop_link(&key, close::NORMAL);
        self.runs += 1;
        let run = self.runs;
        let (stop, stopped) = oneshot::channel::<u32>();
        let (status, mut changes) = watch::channel(Status::default());
        let events = self.events.clone();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                let status = changes.borrow_and_update().clone();
                if events.send(Event::Link { key, run, status }).await.is_err() {
                    return;
                }
            }
        });
        let (endpoint, identity) = (self.endpoint.clone(), Arc::clone(&self.identity));
        let screens = Some(Screens {
            desk: self.events.clone(),
            program: self.config.screen_program.clone(),
        });
        self.tasks.spawn(async move {
            let stopped = async { stopped.await.unwrap_or(close::NORMAL) };
            let stop = link(endpoint, key, config, identity, status, screens, stopped).await;
            (key, run, stop)
        });
        self.links.insert(
            key,
            Running {
                run,
                stop,
                status: Status::default(),
            },
        );
    }

    fn stop_link(&mut self, key: &PublicKeyBytes, code: u32) {
        if let Some(link) = self.links.remove(key) {
            let _ = link.stop.send(code);
            if self.is_home(key) {
                self.home_status.send_replace(Status::default());
            }
        }
    }

    /// A link ended by itself: that control machine refuses this computer.
    fn link_ended(&mut self, key: &PublicKeyBytes, run: u64, stop: Stop) -> Option<Stop> {
        // One that was stopped here, or replaced, is not in the list.
        if self.links.get(key).is_none_or(|link| link.run != run) {
            return None;
        }
        self.links.remove(key);
        if self.is_home(key) {
            self.home = Home::Removed(stop);
            self.home_status.send_replace(Status::default());
        } else {
            tracing::warn!(control = %connect_code(key), "a control machine removed this computer");
            self.forget(key);
        }
        // With connecting by code off, nobody can ever connect again.
        match self.home {
            Home::Removed(stop) if !self.by_code && self.accepted.is_empty() => Some(stop),
            _ => None,
        }
    }

    fn forget(&mut self, key: &PublicKeyBytes) {
        self.accepted.retain(|control| control.key != *key);
        if let Err(err) = self.store.remove(key) {
            tracing::error!(%err, "cannot delete a control machine's access file");
        }
    }

    async fn close(&mut self, code: u32) {
        self.answer(AskToControl::Busy);
        for (_, link) in self.links.drain() {
            let _ = link.stop.send(code);
        }
        let _ = timeout(CLOSING, async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await;
    }

    // ---- questions ------------------------------------------------------

    fn handle(&mut self, event: Event) -> Option<Stop> {
        match event {
            Event::Opened {
                client,
                kind,
                caller,
                out,
            } => self.opened(client, kind, caller, out),
            Event::Said(client, message) => return self.said(client, message),
            Event::Closed(client) => {
                self.clients.remove(&client);
                self.reading.remove(&client);
            }
            Event::Tickets {
                from,
                attempt,
                answer,
            } => self.heard_tickets(&from, attempt, answer),
            Event::Looked(found) => self.looked_for_update(found),
            Event::Updating(result) => match result {
                Ok(()) => {
                    self.update.stage = UpdateStage::Installing;
                    self.installing = Some(Instant::now());
                }
                Err(problem) => self.update.stage = UpdateStage::Failed(problem),
            },
            Event::Ask(ask) => self.ask(ask),
            Event::Screen(ask) => self.ask_screen(ask),
            Event::ScreenOver(id) => {
                if self.watched_by(&id) {
                    tracing::info!("the screen is not shown or asked for any more");
                    self.watching = None;
                }
            }
            Event::Withdrawn(id) => {
                self.grants.remove(&id);
                if self
                    .asking
                    .as_ref()
                    .is_some_and(|asking| asking.ask.id == id)
                {
                    self.asking = None;
                }
            }
            Event::Joined { id, node_id, saved } => {
                self.joined(&id, node_id);
                let _ = saved.send(());
            }
            Event::Server { attempt, joined } => self.server_joined(attempt, joined),
            Event::Link { key, run, status } => {
                let home = self.is_home(&key);
                if let Some(link) = self.links.get_mut(&key)
                    && link.run == run
                {
                    link.status = status.clone();
                    if home {
                        self.home_status.send_replace(status);
                    }
                }
            }
        }
        None
    }

    /// Whether this control machine has access already.
    fn allowed(&self, key: &PublicKeyBytes) -> bool {
        if self.is_home(key) {
            self.home == Home::On
        } else {
            self.accepted.iter().any(|control| control.key == *key)
        }
    }

    /// Whether this control machine sees the screen without asking.
    fn always_allowed(&self, key: &PublicKeyBytes) -> bool {
        self.allowed(key)
            && if self.is_home(key) {
                self.home_always
            } else {
                let mut accepted = self.accepted.iter();
                accepted.any(|control| control.key == *key && control.always)
            }
    }

    /// Changes that. For one that is still asking for access, or is about to
    /// get it, it is remembered with that.
    fn set_always(&mut self, key: &PublicKeyBytes, on: bool) {
        let from = connect_code(key);
        tracing::info!(control = %from, on, "seeing the screen without asking was changed here");
        if let Some(asking) = &mut self.asking
            && asking.ask.from.key == *key
        {
            asking.ask.from.always = on;
        }
        for control in self.grants.values_mut() {
            if control.key == *key {
                control.always = on;
            }
        }
        if self.is_home(key) {
            // One that has no access gets it with `let_in`, if at all.
            if self.home == Home::On || !on {
                self.set_home_always(on);
            }
            return;
        }
        for control in &mut self.accepted {
            if control.key == *key {
                control.always = on;
                if let Err(err) = self.store.save(control) {
                    // Never more than what is saved.
                    control.always = false;
                    tracing::error!(%err, "cannot save who sees the screen without asking");
                }
            }
        }
    }

    fn set_home_always(&mut self, on: bool) {
        self.home_always = on;
        if let Err(err) = self.store.set_home_always(on) {
            self.home_always = false;
            tracing::error!(%err, "cannot save who sees the screen without asking");
        }
    }

    fn ask(&mut self, ask: Ask) {
        if self.allowed(&ask.from.key) {
            self.grant(ask);
            return;
        }
        let now = Instant::now();
        while self
            .asked
            .front()
            .is_some_and(|shown| now.duration_since(*shown) >= ASK_WINDOW)
        {
            self.asked.pop_front();
        }
        // The same control machine calling again takes the place of its call.
        if self
            .asking
            .as_ref()
            .is_some_and(|asking| asking.ask.from.key == ask.from.key)
        {
            self.answer(AskToControl::Busy);
        }
        let home = self.is_home(&ask.from.key);
        let refusal = if self.clients.is_empty() {
            Some(AskToControl::NobodyThere)
        } else if self.asking.is_some()
            || self.asked.len() >= MAX_ASKS
            || (!home && self.accepted.len() >= MAX_ACCEPTED)
        {
            Some(AskToControl::Busy)
        } else {
            None
        };
        let from = connect_code(&ask.from.key);
        if let Some(refusal) = refusal {
            tracing::info!(%from, who = %ask.from.who, ?refusal, "a request to connect was not shown");
            let _ = ask.answer.try_send(refusal);
            return;
        }
        tracing::info!(%from, who = %ask.from.who, machine = %ask.from.machine, "asked to connect");
        let _ = ask.answer.try_send(AskToControl::Ringing);
        self.asked.push_back(now);
        self.asking = Some(Asking {
            ask,
            until: now + self.config.answer_time,
        });
    }

    /// Ends the question on the screen, if any, without giving access.
    fn answer(&mut self, answer: AskToControl) {
        if let Some(Asking { ask, .. }) = self.asking.take() {
            tracing::info!(from = %connect_code(&ask.from.key), ?answer, "request to connect ended");
            let _ = ask.answer.try_send(answer);
        }
    }

    /// Says yes. Access starts when the control machine has registered this
    /// computer ([`Self::joined`]).
    fn grant(&mut self, ask: Ask) {
        let accepted = AskToControl::Accepted {
            agent_ver: env!("CARGO_PKG_VERSION").to_owned(),
            os: Os::current(),
            arch: Arch::current(),
            hw_fp: host::hardware_fingerprint(),
            hostname: host::hostname(),
        };
        if ask.answer.try_send(accepted).is_ok() {
            self.grants.insert(ask.id, ask.from);
        }
    }

    fn joined(&mut self, id: &RequestId, node_id: NodeId) {
        // Gone if the person ended its access in the meantime.
        let Some(mut control) = self.grants.remove(id) else {
            return;
        };
        control.node_id = node_id;
        self.let_in(control);
    }

    // ---- the screen ------------------------------------------------------

    fn watched_by(&self, id: &RequestId) -> bool {
        self.watching
            .as_ref()
            .is_some_and(|watching| watching.ask.id == *id)
    }

    /// A control machine with access would like to see the screen.
    fn ask_screen(&mut self, ask: screen::Ask) {
        let from = connect_code(&ask.from);
        let now = Instant::now();
        while self
            .screen_asked
            .front()
            .is_some_and(|shown| now.duration_since(*shown) >= ASK_WINDOW)
        {
            self.screen_asked.pop_front();
        }
        let always = self.always_allowed(&ask.from);
        let front = ipc::screen_session();
        let somebody = self
            .clients
            .values()
            .any(|client| in_front(client, front) && client.kind != ClientKind::Console);
        let refusal = if !self.allowed(&ask.from) {
            Some(ScreenProblem::Declined)
        } else if self.watching.is_some() {
            Some(ScreenProblem::Busy)
        } else if always {
            None
        } else if !somebody {
            Some(ScreenProblem::NobodyThere)
        } else if self.screen_asked.len() >= MAX_ASKS {
            Some(ScreenProblem::Busy)
        } else {
            None
        };
        if let Some(problem) = refusal {
            tracing::info!(%from, who = %ask.who, ?problem, "the screen was not shown");
            let _ = ask.answer.try_send(Verdict::No(problem));
            return;
        }
        let until = if always {
            tracing::info!(%from, who = %ask.who, "the screen is shown without asking, as set here");
            let _ = ask.answer.try_send(Verdict::Yes { control: true });
            None
        } else {
            tracing::info!(%from, who = %ask.who, "asked to see the screen");
            self.screen_asked.push_back(now);
            let seconds = u32::try_from(SCREEN_ANSWER.as_secs()).unwrap_or(0);
            let _ = ask.answer.try_send(Verdict::Asking(seconds));
            Some(now + SCREEN_ANSWER)
        };
        self.watching = Some(Watching { ask, until });
    }

    /// Ends the question about the screen, if there is one.
    fn refuse_screen(&mut self, problem: ScreenProblem) {
        if let Some(watching) = self.watching.take_if(|watching| watching.until.is_some()) {
            tracing::info!(?problem, "the screen was not shown");
            let _ = watching.ask.answer.try_send(Verdict::No(problem));
        }
    }

    fn answer_screen(&mut self, id: &RequestId, answer: ScreenAnswer) {
        if !self.watched_by(id) {
            return;
        }
        let control = match answer {
            ScreenAnswer::No => return self.refuse_screen(ScreenProblem::Declined),
            ScreenAnswer::Look => false,
            ScreenAnswer::Control => true,
        };
        if let Some(watching) = &mut self.watching
            && watching.until.take().is_some()
        {
            tracing::info!(control, "seeing the screen was allowed at this computer");
            self.screen_asked.clear();
            let _ = watching.ask.answer.try_send(Verdict::Yes { control });
        }
    }

    // ---- new versions ---------------------------------------------------

    fn busy_updating(&self) -> bool {
        matches!(
            self.update.stage,
            UpdateStage::Fetching | UpdateStage::Installing
        )
    }

    fn look_after_updates(&mut self) {
        let Some(updates) = &self.config.updates else {
            return;
        };
        if self
            .installing
            .is_some_and(|since| since.elapsed() >= updates::SETUP_TIME)
        {
            tracing::error!("the update did not finish");
            self.installing = None;
            self.update.stage = UpdateStage::Failed(UpdateProblem::Failed);
        }
        if Instant::now() < self.look_at || self.looking_for_update || self.busy_updating() {
            return;
        }
        self.looking_for_update = true;
        self.look_at = Instant::now() + updates::LOOK_AGAIN;
        let (updates, events) = (updates.clone(), self.events.clone());
        tokio::spawn(async move {
            let found = updates.look().await;
            let _ = events.send(Event::Looked(found)).await;
        });
    }

    fn looked_for_update(&mut self, found: Result<Option<Release>, UpdateError>) {
        self.looking_for_update = false;
        self.update.looks += 1;
        if self.busy_updating() {
            return;
        }
        match found {
            Ok(release) => {
                self.update.version = release.as_ref().map(|new| new.version.to_string());
                self.update.stage = UpdateStage::Idle;
                self.release = release;
            }
            // What was found before still stands.
            Err(err) => {
                tracing::info!(%err, "cannot look for a new version");
                self.update.stage = UpdateStage::Failed(updates::problem(err));
            }
        }
    }

    fn install_update(&mut self) {
        // One at a time: a second click changes nothing.
        if self.busy_updating() {
            return;
        }
        let (Some(updates), Some(release)) = (&self.config.updates, &self.release) else {
            return;
        };
        tracing::info!(version = %release.version, "an update was asked for");
        self.update.stage = UpdateStage::Fetching;
        let (updates, release) = (updates.clone(), release.clone());
        let folder = updates::folder(&self.config.key_file);
        let events = self.events.clone();
        tokio::spawn(async move {
            let result = updates.install(&release, folder).await;
            let _ = events.send(Event::Updating(result)).await;
        });
    }

    // ---- asking for help ------------------------------------------------

    /// Who a request for help goes to: one, so that nobody waits for an
    /// answer from the wrong people. A server this computer joined comes
    /// first, then the setup file's control machine, then someone who was
    /// accepted; of several, one that is connected.
    fn find_helper(&self) -> Option<(PublicKeyBytes, Helper)> {
        let connected = |key: &PublicKeyBytes| {
            self.links
                .get(key)
                .is_some_and(|link| link.status.connected)
        };
        let of = |server: bool| {
            let mut these: Vec<&Control> = self
                .accepted
                .iter()
                .filter(|control| control.server == server)
                .collect();
            these.sort_by_key(|control| !connected(&control.key));
            these.first().map(|control| {
                let helper = Helper {
                    name: control.who.clone(),
                    connected: connected(&control.key),
                };
                (control.key, helper)
            })
        };
        let home = || {
            let key = self
                .config
                .orchestrator_key
                .filter(|_| self.home == Home::On)?;
            let helper = Helper {
                name: String::new(),
                connected: connected(&key),
            };
            Some((key, helper))
        };
        of(true).or_else(home).or_else(|| of(false))
    }

    /// Keeps who helps up to date, and their answers while someone reads.
    fn look_after_help(&mut self) {
        let found = self.find_helper();
        let key = found.as_ref().map(|(key, _)| *key);
        if key != self.helper {
            // Somebody else's tickets are not shown to the next one.
            self.helper = key;
            self.help.tickets.clear();
            self.looked = None;
        }
        self.help.to = found.map(|(_, helper)| helper);
        let every = if self.reading.is_empty() {
            LOOK_SELDOM
        } else {
            LOOK_OFTEN
        };
        let due = self.looked.is_none_or(|at| at.elapsed() >= every);
        if due
            && !self.looking
            && !self.clients.is_empty()
            && let Some(line) = self
                .line()
                .filter(|line| self.too_old.as_ref() != Some(line))
        {
            self.looking = true;
            self.request(line, ToTickets::List, 0);
        }
    }

    fn line(&self) -> Option<Line> {
        self.links.get(&self.helper?)?.status.line.clone()
    }

    fn request(&self, line: Line, request: ToTickets, attempt: u32) {
        let (Some(from), events) = (self.helper, self.events.clone()) else {
            return;
        };
        tokio::spawn(async move {
            let answer = tickets::ask(&line, &request).await;
            let event = Event::Tickets {
                from,
                attempt,
                answer,
            };
            let _ = events.send(event).await;
        });
    }

    fn ask_helper(&mut self, request: ToTickets) {
        // One at a time: a second click sends nothing twice.
        if self.help.attempt > 0 && self.help.sent.is_none() {
            return;
        }
        self.help.attempt += 1;
        self.help.sent = None;
        let line = self.line();
        if let Some(line) = line {
            self.request(line, request, self.help.attempt);
        } else {
            self.help.sent = Some(Err(TicketProblem::NotConnected));
        }
    }

    fn heard_tickets(
        &mut self,
        from: &PublicKeyBytes,
        attempt: u32,
        answer: Result<Vec<Ticket>, TicketProblem>,
    ) {
        if attempt == 0 {
            self.looking = false;
        }
        self.looked = Some(Instant::now());
        if answer == Err(TicketProblem::TooOld) {
            self.too_old = self.line();
        }
        if attempt > 0 && attempt == self.help.attempt {
            self.help.sent = Some(answer.as_ref().map(|_| ()).map_err(|problem| *problem));
        }
        if self.helper.as_ref() == Some(from)
            && let Ok(tickets) = answer
        {
            self.help.tickets = tickets;
        }
    }

    fn join_server(&mut self, number: String) {
        // One at a time: a second click changes nothing.
        if self.joining.attempt > 0 && self.joining.stage == JoinStage::Working {
            return;
        }
        self.joining = Joining {
            attempt: self.joining.attempt + 1,
            stage: JoinStage::Working,
        };
        let attempt = self.joining.attempt;
        if self.accepted.len() >= MAX_ACCEPTED {
            self.server_joined(attempt, Err(JoinProblem::TooMany));
            return;
        }
        let (endpoint, config) = (self.endpoint.clone(), self.config.clone());
        let events = self.events.clone();
        tokio::spawn(async move {
            let joined = server::join(endpoint, &config, &number).await;
            let _ = events.send(Event::Server { attempt, joined }).await;
        });
    }

    fn server_joined(&mut self, attempt: u32, joined: Result<Control, JoinProblem>) {
        if self.joining.attempt != attempt {
            return;
        }
        self.joining.stage = match joined {
            Ok(control) => {
                self.let_in(control);
                JoinStage::Joined
            }
            Err(problem) => {
                tracing::info!(?problem, "no server was joined");
                JoinStage::Failed(problem)
            }
        };
    }

    /// Saves and starts the access of a control machine that knows this
    /// computer now.
    fn let_in(&mut self, mut control: Control) {
        tracing::info!(
            control = %connect_code(&control.key),
            who = %control.who,
            node = %control.node_id,
            "access given"
        );
        if self.is_home(&control.key) {
            if let Some(path) = &self.config.node_id_file
                && let Err(err) = host::save_node_id(path, &control.node_id)
            {
                tracing::error!(%err, "cannot save the node id");
            }
            // The token's work is done, whether or not it was ever used.
            self.config.enroll_token = None;
            if let Some(path) = &self.config.enroll_token_file {
                let _ = std::fs::remove_file(path);
            }
            self.config.node_id = control.node_id;
            self.home_on();
            if control.always {
                self.set_home_always(true);
            }
            return;
        }
        // One that had access already and called again keeps what it had.
        control.always |= self.always_allowed(&control.key);
        if let Err(err) = self.store.save(&control) {
            tracing::error!(%err, "cannot save the access; it lasts until the agent restarts");
        }
        self.accepted.retain(|other| other.key != control.key);
        self.start(&control);
        self.accepted.push(control);
    }

    fn home_on(&mut self) {
        if let Err(err) = self.store.set_home_off(false) {
            tracing::error!(%err, "cannot save that access is on");
        }
        self.home = Home::On;
        self.start_home();
    }

    // ---- windows --------------------------------------------------------

    fn opened(
        &mut self,
        client: ClientId,
        kind: ClientKind,
        caller: Caller,
        out: mpsc::Sender<AgentToWindow>,
    ) {
        if kind != ClientKind::Console {
            // One window and one icon per person: the newest.
            self.clients.retain(|_, other| {
                let old = other.kind == kind && other.caller.who == caller.who;
                if old {
                    let _ = other.out.try_send(AgentToWindow::Replaced);
                }
                !old
            });
        }
        self.clients.insert(
            client,
            Client {
                kind,
                caller,
                out,
                shown: None,
            },
        );
    }

    fn said(&mut self, client: ClientId, message: WindowToAgent) -> Option<Stop> {
        // A window that was replaced has nothing more to say.
        let from = self.clients.get(&client)?;
        if !from.caller.may_accept
            && matches!(
                message,
                WindowToAgent::Answer { accept: true, .. }
                    | WindowToAgent::NewCode
                    | WindowToAgent::JoinServer { .. }
                    | WindowToAgent::AlwaysAllow { on: true, .. }
            )
        {
            let _ = from.out.try_send(AgentToWindow::AdminNeeded);
            return None;
        }
        let in_front = in_front(from, ipc::screen_session());
        match message {
            WindowToAgent::Hello { .. } => {}
            WindowToAgent::AnswerScreen { request_id, answer } => {
                // It is not the screen of anybody who is signed in elsewhere.
                if in_front || answer == ScreenAnswer::No {
                    self.answer_screen(&request_id, answer);
                }
            }
            WindowToAgent::AlwaysAllow { control, on } => self.set_always(&control, on),
            WindowToAgent::Answer { request_id, accept } => {
                // The answer to an older question answers nothing.
                if self
                    .asking
                    .as_ref()
                    .is_none_or(|asking| asking.ask.id != request_id)
                {
                    return None;
                }
                if !accept {
                    self.answer(AskToControl::Declined);
                } else if let Some(Asking { ask, .. }) = self.asking.take() {
                    tracing::info!(from = %connect_code(&ask.from.key), "accepted at this computer");
                    self.asked.clear();
                    self.grant(ask);
                }
            }
            WindowToAgent::Disconnect { control } => self.disconnect(&control),
            WindowToAgent::Reconnect { control } => {
                if self.is_home(&control) && self.home == Home::Off && self.home_known() {
                    tracing::info!("access turned on again at this computer");
                    self.home_on();
                }
            }
            WindowToAgent::NewCode => {
                tracing::info!("a new code was asked for at this computer");
                return Some(Stop::NewCode);
            }
            WindowToAgent::JoinServer { number } => {
                tracing::info!("joining a server was asked for at this computer");
                self.join_server(number);
            }
            WindowToAgent::Say { text } => self.ask_helper(ToTickets::Say { text }),
            WindowToAgent::Solved => self.ask_helper(ToTickets::Solved),
            WindowToAgent::LookForUpdate => self.look_at = Instant::now(),
            WindowToAgent::Update => self.install_update(),
            WindowToAgent::Reading(reading) => {
                if reading {
                    self.reading.insert(client);
                    self.looked = None;
                } else {
                    self.reading.remove(&client);
                }
            }
        }
        None
    }

    fn disconnect(&mut self, key: &PublicKeyBytes) {
        self.grants.retain(|_, control| control.key != *key);
        if self.is_home(key) {
            if self.home == Home::On {
                self.home = Home::Off;
                if let Err(err) = self.store.set_home_off(true) {
                    tracing::error!(%err, "cannot save that access is off");
                }
            }
            self.set_home_always(false);
        } else {
            self.forget(key);
        }
        tracing::info!(control = %connect_code(key), "access ended at this computer");
        self.stop_link(key, close::DISMISSED);
    }

    /// Whether the home control machine knows this computer or could still
    /// enrol it. After a new code it does neither, so there is nothing to
    /// turn on again.
    fn home_known(&self) -> bool {
        !self.config.node_id.0.is_empty()
            || self.config.enroll_token.is_some()
            || [&self.config.node_id_file, &self.config.enroll_token_file]
                .into_iter()
                .flatten()
                .any(|path| path.exists())
    }

    fn controls(&self) -> Vec<ControlState> {
        let state = |key: &PublicKeyBytes| {
            let status = self.links.get(key).map(|link| &link.status);
            let link = match status {
                Some(status) if status.connected => LinkState::Connected,
                Some(status) if status.waiting => LinkState::Waiting,
                _ => LinkState::Connecting,
            };
            (link, status.map_or(0, |status| status.running))
        };
        let mut controls = Vec::new();
        if let Some(key) = self.config.orchestrator_key
            && (self.home == Home::On || self.home_known())
        {
            let (link, running) = match self.home {
                Home::On => state(&key),
                Home::None | Home::Off => (LinkState::Off, 0),
                Home::Removed(_) => (LinkState::Removed, 0),
            };
            controls.push(ControlState {
                key,
                who: String::new(),
                machine: String::new(),
                home: true,
                server: false,
                link,
                running,
                always: self.always_allowed(&key),
            });
        }
        controls.extend(self.accepted.iter().map(|control| {
            let (link, running) = state(&control.key);
            ControlState {
                key: control.key,
                who: control.who.clone(),
                machine: control.machine.clone(),
                home: false,
                server: control.server,
                link,
                running,
                always: control.always,
            }
        }));
        controls
    }

    /// Tells every window what is new.
    fn show(&mut self) {
        let now = Instant::now();
        let seconds_left = self.asking.as_ref().map_or(0, |asking| {
            u32::try_from(asking.until.saturating_duration_since(now).as_secs()).unwrap_or(0)
        });
        let common = DeskState {
            code: connect_code(&self.identity.public_key()),
            online: self.online,
            by_code: self.by_code,
            controls: self.controls(),
            ask: self.asking.as_ref().map(|Asking { ask, .. }| AskState {
                request_id: ask.id.clone(),
                control: ask.from.key,
                who: ask.from.who.clone(),
                machine: ask.from.machine.clone(),
                number: connect_code(&ask.from.key),
                seconds_left: 0,
            }),
            may_accept: false,
            windows: 0,
            joining: self.joining,
            help: self.help.clone(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            update: self.update.clone(),
            screen_ask: self
                .watching
                .as_ref()
                .filter(|watching| watching.until.is_some())
                .map(|watching| ScreenAsk {
                    request_id: watching.ask.id.clone(),
                    control: watching.ask.from,
                    who: watching.ask.who.clone(),
                    seconds_left: 0,
                }),
            screen_seen_by: self
                .watching
                .as_ref()
                .filter(|watching| watching.until.is_none())
                .map(|watching| watching.ask.who.clone()),
        };
        let screen_seconds = self
            .watching
            .as_ref()
            .and_then(|watching| watching.until)
            .map_or(0, |until| {
                u32::try_from(until.saturating_duration_since(now).as_secs()).unwrap_or(0)
            });
        let front = ipc::screen_session();
        let mut windows: HashMap<String, u32> = HashMap::new();
        for client in self.clients.values() {
            if client.kind == ClientKind::Window {
                *windows.entry(client.caller.who.clone()).or_default() += 1;
            }
        }
        let mut gone = HashSet::new();
        for (id, client) in &mut self.clients {
            let mut state = common.clone();
            state.may_accept = client.caller.may_accept;
            if !in_front(client, front) {
                state.screen_ask = None;
            }
            state.windows = windows.get(&client.caller.who).copied().unwrap_or(0);
            if client.shown.as_ref() == Some(&state) {
                continue;
            }
            client.shown = Some(state.clone());
            if let Some(ask) = &mut state.ask {
                ask.seconds_left = seconds_left;
            }
            if let Some(ask) = &mut state.screen_ask {
                ask.seconds_left = screen_seconds;
            }
            // A window that does not keep up is closed.
            if client.out.try_send(AgentToWindow::State(state)).is_err() {
                gone.insert(*id);
            }
        }
        self.clients.retain(|id, _| !gone.contains(id));
    }
}

/// Whether this person is the one in front of the screen: several can be
/// signed in, and only their own screen is theirs to show.
fn in_front(client: &Client, screen_session: Option<u32>) -> bool {
    screen_session.is_none_or(|session| client.caller.session == session)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Person {
        id: ClientId,
        screen: mpsc::Receiver<AgentToWindow>,
    }

    async fn desk(dir: &std::path::Path) -> Desk {
        let identity = Arc::new(NodeIdentity::generate().unwrap());
        let net = net::NetConfig {
            relays: Relays::Disabled,
            ..net::NetConfig::default()
        };
        let endpoint = net::endpoint(&identity, &net).await.unwrap();
        let mut config = AgentConfig::new(
            PublicKeyBytes::from([1; 32]),
            String::new(),
            dir.join("node.key"),
        );
        config.relays = Relays::Disabled;
        config.node_id = NodeId::from("n_home");
        let (events, _) = mpsc::channel(8);
        let (status, _) = watch::channel(Status::default());
        Desk::new(endpoint, config, identity, status, events, true)
    }

    fn sit_down(desk: &mut Desk, id: ClientId, may_accept: bool) -> Person {
        let (out, screen) = mpsc::channel(32);
        let caller = Caller {
            may_accept,
            who: format!("person {id}"),
            session: ipc::screen_session().unwrap_or(0),
        };
        desk.opened(id, ClientKind::Window, caller, out);
        Person { id, screen }
    }

    fn call(desk: &mut Desk, id: &str, key: u8) -> mpsc::Receiver<AskToControl> {
        let (answer, answers) = mpsc::channel(2);
        desk.ask(Ask {
            id: RequestId::from(id),
            from: Control {
                key: PublicKeyBytes::from([key; 32]),
                who: "alex".into(),
                machine: "ALEX-PC".into(),
                relay: None,
                addresses: Vec::new(),
                node_id: NodeId::from(""),
                server: false,
                always: false,
            },
            answer,
        });
        answers
    }

    fn answer(id: &str, accept: bool) -> WindowToAgent {
        WindowToAgent::Answer {
            request_id: RequestId::from(id),
            accept,
        }
    }

    #[tokio::test]
    async fn giving_access_needs_an_administrator_and_ending_it_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut desk = desk(dir.path()).await;
        let mut child = sit_down(&mut desk, 1, false);
        let mut call_1 = call(&mut desk, "r_1", 7);
        assert_eq!(call_1.try_recv().unwrap(), AskToControl::Ringing);

        assert_eq!(desk.said(child.id, answer("r_1", true)), None);
        assert_eq!(child.screen.try_recv().unwrap(), AgentToWindow::AdminNeeded);
        assert_eq!(desk.said(child.id, WindowToAgent::NewCode), None);
        assert_eq!(child.screen.try_recv().unwrap(), AgentToWindow::AdminNeeded);
        let number = "4821 0937 5516 2240 7713".to_owned();
        desk.said(child.id, WindowToAgent::JoinServer { number });
        assert_eq!(child.screen.try_recv().unwrap(), AgentToWindow::AdminNeeded);
        assert_eq!(desk.joining.attempt, 0, "a server was not even called");
        assert!(desk.asking.is_some() && desk.grants.is_empty());
        assert!(call_1.try_recv().is_err(), "the caller hears nothing yet");
        assert_eq!(desk.said(child.id, answer("r_1", false)), None);
        assert_eq!(call_1.try_recv().unwrap(), AskToControl::Declined);

        let mut call_2 = call(&mut desk, "r_2", 7);
        assert_eq!(call_2.try_recv().unwrap(), AskToControl::Ringing);
        let admin = sit_down(&mut desk, 2, true);
        // An answer to the question before this one does not count.
        desk.said(admin.id, answer("r_1", true));
        assert!(desk.asking.is_some());
        desk.said(admin.id, answer("r_2", true));
        assert!(matches!(
            call_2.try_recv().unwrap(),
            AskToControl::Accepted { .. }
        ));
        desk.joined(&RequestId::from("r_2"), NodeId::from("n_2"));
        assert_eq!(desk.store.load().len(), 1);

        let control = PublicKeyBytes::from([7; 32]);
        desk.said(child.id, WindowToAgent::Disconnect { control });
        assert!(desk.store.load().is_empty() && desk.links.is_empty());
        assert_eq!(
            desk.said(admin.id, WindowToAgent::NewCode),
            Some(Stop::NewCode)
        );
    }

    /// Ending access also stops a call that was let in a moment ago and has
    /// not finished joining, and nobody joins without having been accepted.
    #[tokio::test]
    async fn joining_needs_an_accept_that_still_stands() {
        let dir = tempfile::tempdir().unwrap();
        let mut desk = desk(dir.path()).await;
        let admin = sit_down(&mut desk, 1, true);
        let _call = call(&mut desk, "r_1", 7);
        desk.joined(&RequestId::from("r_1"), NodeId::from("n_1"));
        assert!(desk.store.load().is_empty(), "joined while still ringing");

        desk.said(admin.id, answer("r_1", true));
        let control = PublicKeyBytes::from([7; 32]);
        desk.said(admin.id, WindowToAgent::Disconnect { control });
        desk.joined(&RequestId::from("r_1"), NodeId::from("n_1"));
        assert!(desk.store.load().is_empty() && desk.links.is_empty());
    }

    /// The public client setup names no control machine: nobody has access,
    /// nobody is shown, and whoever asks is a stranger until accepted.
    #[tokio::test]
    async fn without_a_home_nobody_has_access_until_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let mut desk = desk(dir.path()).await;
        desk.config.orchestrator_key = None;
        desk.home = Home::None;
        desk.start_home();
        assert!(desk.links.is_empty() && desk.controls().is_empty());

        let admin = sit_down(&mut desk, 1, true);
        // Not even the all-zero key counts as "home".
        for key in [0, 7] {
            let control = PublicKeyBytes::from([key; 32]);
            assert!(!desk.allowed(&control));
            desk.said(admin.id, WindowToAgent::Reconnect { control });
            assert!(!desk.allowed(&control) && desk.links.is_empty());
        }
        let mut ringing = call(&mut desk, "r_1", 7);
        assert_eq!(ringing.try_recv().unwrap(), AskToControl::Ringing);
        assert!(ringing.try_recv().is_err() && desk.grants.is_empty());
        desk.said(admin.id, answer("r_1", true));
        desk.joined(&RequestId::from("r_1"), NodeId::from("n_1"));
        assert!(desk.allowed(&PublicKeyBytes::from([7; 32])));
        let shown = desk.controls();
        assert!(shown.len() == 1 && !shown[0].home);
    }

    #[tokio::test]
    async fn questions_are_few_and_one_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut desk = desk(dir.path()).await;
        let mut nobody = call(&mut desk, "r_0", 7);
        assert_eq!(nobody.try_recv().unwrap(), AskToControl::NobodyThere);

        let admin = sit_down(&mut desk, 1, true);
        let mut first = call(&mut desk, "r_1", 7);
        assert_eq!(first.try_recv().unwrap(), AskToControl::Ringing);
        let mut other = call(&mut desk, "r_2", 8);
        assert_eq!(other.try_recv().unwrap(), AskToControl::Busy);
        // The same caller again takes the place of the first call.
        let mut again = call(&mut desk, "r_3", 7);
        assert_eq!(first.try_recv().unwrap(), AskToControl::Busy);
        assert_eq!(again.try_recv().unwrap(), AskToControl::Ringing);
        for number in 3..=MAX_ASKS {
            desk.answer(AskToControl::Declined);
            let id = format!("r_x{number}");
            // Other callers do not get around the limit.
            let key = 20 + u8::try_from(number).unwrap();
            let mut next = call(&mut desk, &id, key);
            assert_eq!(next.try_recv().unwrap(), AskToControl::Ringing);
        }
        desk.answer(AskToControl::Declined);
        let mut late = call(&mut desk, "r_late", 7);
        assert_eq!(late.try_recv().unwrap(), AskToControl::Busy);
        assert!(desk.asking.is_none());
        drop(admin);
    }

    fn look(desk: &mut Desk, id: &str, key: u8) -> mpsc::Receiver<Verdict> {
        let (answer, answers) = mpsc::channel(2);
        desk.ask_screen(screen::Ask {
            id: RequestId::from(id),
            from: PublicKeyBytes::from([key; 32]),
            who: "alex".into(),
            answer,
        });
        answers
    }

    fn answer_look(id: &str, answer: ScreenAnswer) -> WindowToAgent {
        WindowToAgent::AnswerScreen {
            request_id: RequestId::from(id),
            answer,
        }
    }

    /// Proposed for the user's guards: nobody sees the screen unless the
    /// person in front of it allows it, each time.
    #[tokio::test]
    async fn the_screen_is_shown_only_when_the_person_in_front_of_it_allows_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut desk = desk(dir.path()).await;
        let nobody = |answers: &mut mpsc::Receiver<Verdict>| {
            assert_eq!(
                answers.try_recv().unwrap(),
                Verdict::No(ScreenProblem::NobodyThere)
            );
        };
        nobody(&mut look(&mut desk, "s_0", 1));

        // Somebody signed in elsewhere is not asked, and cannot say yes.
        if let Some(session) = ipc::screen_session() {
            let mut away = sit_down(&mut desk, 9, true);
            desk.clients.get_mut(&9).unwrap().caller.session = session + 1;
            nobody(&mut look(&mut desk, "s_1", 1));
            let person = sit_down(&mut desk, 1, false);
            let mut asked = look(&mut desk, "s_2", 1);
            assert_eq!(asked.try_recv().unwrap(), Verdict::Asking(60));
            desk.show();
            while let Ok(message) = away.screen.try_recv() {
                assert!(
                    matches!(message, AgentToWindow::State(state) if state.screen_ask.is_none())
                );
            }
            desk.said(away.id, answer_look("s_2", ScreenAnswer::Control));
            assert!(asked.try_recv().is_err());
            desk.said(person.id, answer_look("s_2", ScreenAnswer::No));
            assert_eq!(
                asked.try_recv().unwrap(),
                Verdict::No(ScreenProblem::Declined)
            );
        }

        let person = sit_down(&mut desk, 1, false);
        // A control machine without access is not even shown.
        let mut stranger = look(&mut desk, "s_3", 7);
        assert_eq!(
            stranger.try_recv().unwrap(),
            Verdict::No(ScreenProblem::Declined)
        );
        for (id, answer, control) in [
            ("s_4", ScreenAnswer::Look, false),
            ("s_5", ScreenAnswer::Control, true),
        ] {
            let mut asked = look(&mut desk, id, 1);
            assert_eq!(asked.try_recv().unwrap(), Verdict::Asking(60));
            // An answer to an older question is none.
            desk.said(person.id, answer_look("s_0", ScreenAnswer::Control));
            assert!(asked.try_recv().is_err());
            desk.said(person.id, answer_look(id, answer));
            assert_eq!(asked.try_recv().unwrap(), Verdict::Yes { control });
            // Answering again gives nothing more.
            desk.said(person.id, answer_look(id, ScreenAnswer::Control));
            assert!(asked.try_recv().is_err());
            let mut second = look(&mut desk, "s_6", 1);
            assert_eq!(second.try_recv().unwrap(), Verdict::No(ScreenProblem::Busy));
            desk.handle(Event::ScreenOver(RequestId::from(id)));
            assert!(desk.watching.is_none(), "and next time it asks again");
        }
    }

    fn always(key: u8, on: bool) -> WindowToAgent {
        WindowToAgent::AlwaysAllow {
            control: PublicKeyBytes::from([key; 32]),
            on,
        }
    }

    /// Asks for the screen, says how that was answered, and ends it.
    fn try_look(desk: &mut Desk, key: u8) -> Verdict {
        let mut answers = look(desk, "s_try", key);
        let verdict = answers.try_recv().unwrap();
        desk.handle(Event::ScreenOver(RequestId::from("s_try")));
        verdict
    }

    /// Lets the control machine with this key in, as a person here would.
    fn let_in(desk: &mut Desk, admin: ClientId, key: u8) {
        let id = format!("r_{key}");
        let _call = call(desk, &id, key);
        desk.said(admin, answer(&id, true));
        desk.joined(&RequestId::from(id.as_str()), NodeId::from("n_x"));
    }

    const YES: Verdict = Verdict::Yes { control: true };

    /// Proposed for the user's guards: only an administrator lets somebody
    /// in without asking, only that one, and anyone here can take it back.
    #[tokio::test]
    async fn always_allowing_is_for_one_and_takes_an_administrator() {
        let dir = tempfile::tempdir().unwrap();
        let mut desk = desk(dir.path()).await;
        let mut person = sit_down(&mut desk, 1, false);
        let admin = sit_down(&mut desk, 2, true);
        for key in [7, 8] {
            let_in(&mut desk, admin.id, key);
        }
        // 1 is the setup file's control machine, 7 and 8 were accepted.
        for key in [1, 7] {
            desk.said(person.id, always(key, true));
            let refused = person.screen.try_recv().unwrap();
            assert_eq!(refused, AgentToWindow::AdminNeeded);
            assert_eq!(try_look(&mut desk, key), Verdict::Asking(60));

            desk.said(admin.id, always(key, true));
            assert_eq!(try_look(&mut desk, key), YES);
            let others = [1, 7, 8].into_iter().filter(|other| *other != key);
            for other in others {
                assert_eq!(try_look(&mut desk, other), Verdict::Asking(60), "{other}");
            }
            // Taking it back needs nobody special, and counts at once.
            desk.said(person.id, always(key, false));
            assert_eq!(try_look(&mut desk, key), Verdict::Asking(60));
            desk.screen_asked.clear();
        }
        // Somebody without access gets nothing by it.
        desk.said(admin.id, always(9, true));
        assert_eq!(try_look(&mut desk, 9), Verdict::No(ScreenProblem::Declined));
        assert!(!desk.allowed(&PublicKeyBytes::from([9; 32])));
    }

    /// What it is for: a computer where nobody sits. It holds however often
    /// they come back, and after a restart.
    #[tokio::test]
    async fn who_is_always_allowed_needs_nobody_there() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = desk(dir.path()).await;
        let admin = sit_down(&mut first, 1, true);
        let_in(&mut first, admin.id, 7);
        for key in [1, 7] {
            first.said(admin.id, always(key, true));
        }
        first.handle(Event::Closed(admin.id));
        for _ in 0..=MAX_ASKS {
            assert_eq!(try_look(&mut first, 7), YES);
        }
        // Calling again by code, with access: it keeps it.
        let _call = call(&mut first, "r_again", 7);
        first.joined(&RequestId::from("r_again"), NodeId::from("n_y"));
        assert_eq!(try_look(&mut first, 7), YES);
        drop(first);

        let mut again = desk(dir.path()).await;
        for key in [1, 7] {
            assert_eq!(try_look(&mut again, key), YES, "after a restart: {key}");
        }
    }

    /// It ends with the access: whoever is let in again is asked again.
    #[tokio::test]
    async fn ending_access_ends_always_allowing() {
        let dir = tempfile::tempdir().unwrap();
        let mut desk = desk(dir.path()).await;
        let person = sit_down(&mut desk, 1, false);
        let admin = sit_down(&mut desk, 2, true);
        let_in(&mut desk, admin.id, 7);
        for key in [1, 7] {
            desk.said(admin.id, always(key, true));
            let control = PublicKeyBytes::from([key; 32]);
            desk.said(person.id, WindowToAgent::Disconnect { control });
            assert_eq!(
                try_look(&mut desk, key),
                Verdict::No(ScreenProblem::Declined)
            );
        }
        let control = PublicKeyBytes::from([1; 32]);
        desk.said(person.id, WindowToAgent::Reconnect { control });
        let_in(&mut desk, admin.id, 7);
        for key in [1, 7] {
            assert!(desk.allowed(&PublicKeyBytes::from([key; 32])), "{key}");
            assert_eq!(try_look(&mut desk, key), Verdict::Asking(60), "{key}");
        }
    }

    /// Chosen together with *Accept*: it counts from then on, and not if
    /// the answer was no.
    #[tokio::test]
    async fn it_can_be_chosen_with_the_first_yes() {
        let dir = tempfile::tempdir().unwrap();
        let mut desk = desk(dir.path()).await;
        let admin = sit_down(&mut desk, 1, true);
        let _call = call(&mut desk, "r_1", 7);
        desk.said(admin.id, always(7, true));
        desk.said(admin.id, answer("r_1", false));
        assert!(!desk.allowed(&PublicKeyBytes::from([7; 32])));
        let_in(&mut desk, admin.id, 7);
        assert_eq!(try_look(&mut desk, 7), Verdict::Asking(60));

        let _call = call(&mut desk, "r_2", 8);
        desk.said(admin.id, always(8, true));
        desk.said(admin.id, answer("r_2", true));
        desk.joined(&RequestId::from("r_2"), NodeId::from("n_2"));
        assert_eq!(try_look(&mut desk, 8), YES);
        assert!(desk.store.load().iter().any(|control| control.always));
    }

    #[tokio::test]
    async fn questions_about_the_screen_are_few() {
        let dir = tempfile::tempdir().unwrap();
        let mut desk = desk(dir.path()).await;
        let _person = sit_down(&mut desk, 1, false);
        for number in 0..MAX_ASKS {
            let mut asked = look(&mut desk, &format!("s_{number}"), 1);
            assert_eq!(asked.try_recv().unwrap(), Verdict::Asking(60));
            desk.refuse_screen(ScreenProblem::NoAnswer);
            assert_eq!(
                asked.try_recv().unwrap(),
                Verdict::No(ScreenProblem::NoAnswer)
            );
        }
        let mut late = look(&mut desk, "s_late", 1);
        assert_eq!(late.try_recv().unwrap(), Verdict::No(ScreenProblem::Busy));
    }
}
