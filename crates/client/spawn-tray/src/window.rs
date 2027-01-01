//! The window: this computer's code, who has access, and the question when
//! someone asks to connect.

use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Layout, Ui, ViewportBuilder, ViewportCommand};
use spawn_core::{ipc::Address, paths};
use spawn_proto::{
    PublicKeyBytes, RequestId, Ticket, TicketProblem, TicketStatus,
    ipc::{
        AskState, ClientKind, ControlState, DeskState, Help, JoinProblem, JoinStage, LinkState,
        ScreenAnswer, ScreenAsk, Update, UpdateProblem, UpdateStage, WindowToAgent,
    },
};

use crate::{
    agent::{self, Act, Link, View},
    give::{Giving, Progress},
    look::{self, Kind},
};

/// The answer buttons work only after the question has been on the screen
/// this long: it opens in front of whatever the person was doing, and a
/// click or key meant for that must not answer it.
const ARMED_AFTER: Duration = Duration::from_millis(1200);
/// How long the copy button says that it copied.
const COPIED_FOR: Duration = Duration::from_secs(2);

/// Opens the window and shows it until it is closed; returns the exit code.
pub(crate) fn run(address: Address) -> i32 {
    let opened = open("Spawn", move |cc| {
        let ctx = cc.egui_ctx.clone();
        let link = Link::start(address, ClientKind::Window, move || ctx.request_repaint())?;
        Ok(Box::new(Window::new(link)))
    });
    if opened {
        return 0;
    }
    // No usable graphics or fonts: the code at least, in a terminal.
    let shown = std::process::Command::new(paths::agent_exe())
        .args(["code", "--pause"])
        .spawn();
    i32::from(shown.is_err())
}

type Creator =
    eframe::Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync + 'static>>;

/// Runs a window of the program's look; `false` if it could not open.
pub(crate) fn open(title: &str, app: impl FnOnce(&eframe::CreationContext<'_>) -> Creator) -> bool {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title(title)
            .with_icon(look::icon(64, false))
            .with_inner_size(look::SIZE)
            .with_min_inner_size(look::MIN_SIZE),
        renderer: eframe::Renderer::Wgpu,
        centered: true,
        ..eframe::NativeOptions::default()
    };
    let result = eframe::run_native(
        title,
        options,
        Box::new(|cc| {
            look::apply(&cc.egui_ctx);
            app(cc)
        }),
    );
    result.is_ok()
}

/// Starts the installed program again, e.g. with `--background`.
pub(crate) fn start_installed(args: &[&str]) {
    let _ = std::process::Command::new(paths::agent_window_exe())
        .args(args)
        .spawn();
}

/// Puts `text` on the clipboard with Windows' own `clip.exe`, which copies
/// plain ASCII such as the code exactly.
fn copy(text: &str) -> bool {
    use std::{
        io::Write,
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if !text.is_ascii() {
        return false;
    }
    let clip = std::env::var_os("SystemRoot")
        .map_or_else(
            || std::path::PathBuf::from(r"C:\Windows"),
            std::path::PathBuf::from,
        )
        .join(r"System32\clip.exe");
    let Ok(mut child) = Command::new(clip)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    else {
        return false;
    };
    // Closing stdin tells clip.exe that this is all.
    let written = child
        .stdin
        .take()
        .is_some_and(|mut input| input.write_all(text.as_bytes()).is_ok());
    child.wait().is_ok_and(|status| status.success()) && written
}

/// What the person did.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Did {
    Copy(String),
    Say(WindowToAgent),
    AsAdministrator(Act),
    AskForNewCode,
    KeepCode,
    AskForServer,
    Join(String),
    NoServer,
    /// Allow this one without asking? And no.
    AskForAlways(PublicKeyBytes),
    KeepAsking,
    /// Allows it for good, together with this answer.
    AlwaysToo(PublicKeyBytes, WindowToAgent),
    Files,
    OpenFiles,
    NoFiles,
    AskForHelp,
    NoHelp,
    Send(String),
    Solved,
}

struct Window {
    link: Link,
    copied: Option<Instant>,
    /// The question on the screen, and since when it has been readable.
    question: Option<(RequestId, Instant)>,
    /// Asked whether they really want a new code.
    confirming: bool,
    /// Asked whether this one may really see the screen without asking.
    allowing: Option<PublicKeyBytes>,
    /// Chosen for the question on the screen: allow them from now on.
    always: bool,
    /// Looking at the files.
    files: bool,
    /// What was dropped last.
    giving: Option<Giving>,
    /// Typing a server's number.
    server: Option<Typing>,
    /// Asking for help, or reading the answers.
    help: Option<Writing>,
    /// Answers the person has seen: how many messages were there.
    read: usize,
}

/// The screen for asking for help.
#[derive(Debug, Default)]
struct Writing {
    text: String,
    /// The last try before this one's, once something was sent.
    after: Option<u32>,
}

/// The screen for joining a server.
#[derive(Debug, Default)]
struct Typing {
    number: String,
    /// The last try before this one's, once *Join server* was pressed.
    after: Option<u32>,
}

impl eframe::App for Window {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        match self.link.view() {
            View::Replaced => ctx.send_viewport_cmd(ViewportCommand::Close),
            View::Outdated(version) => {
                start_installed(&agent::hello_again(version.as_deref()));
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            View::State(state, _) => {
                self.follow_question(ctx, asked(&state));
                self.take_dropped(ctx);
                // Joined: the server is on the list of the everyday screen.
                if state.joining.stage == JoinStage::Joined
                    && let Some(Typing {
                        after: Some(after), ..
                    }) = self.server
                    && state.joining.attempt > after
                {
                    self.server = None;
                }
            }
            View::Waiting | View::NotRunning => self.follow_question(ctx, None),
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let view = self.link.view();
        let did = look::window(ui, frame, |ui| self.screen(ui, &view));
        if let Some(did) = did {
            self.act(ui.ctx(), did);
        }
    }
}

impl Window {
    fn new(link: Link) -> Self {
        Self {
            link,
            copied: None,
            question: None,
            confirming: false,
            allowing: None,
            always: false,
            files: false,
            giving: None,
            server: None,
            help: None,
            read: 0,
        }
    }

    /// Comes to the front with a new question, and steps back after it.
    fn follow_question(&mut self, ctx: &egui::Context, ask: Option<&RequestId>) {
        let shown = self.question.as_ref().map(|(id, _)| id);
        if shown == ask {
            return;
        }
        let level = if let Some(ask) = ask {
            self.question = Some((ask.clone(), Instant::now()));
            self.confirming = false;
            self.allowing = None;
            self.always = false;
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Critical,
            ));
            // Nothing keeps the focus: Enter answers nothing by accident.
            ctx.memory_mut(|memory| {
                if let Some(id) = memory.focused() {
                    memory.surrender_focus(id);
                }
            });
            egui::WindowLevel::AlwaysOnTop
        } else {
            self.question = None;
            egui::WindowLevel::Normal
        };
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(level));
        ctx.request_repaint();
    }

    /// Files dropped anywhere on the window go to the shared folder. Not
    /// while there is a question: that comes first.
    fn take_dropped(&mut self, ctx: &egui::Context) {
        let dropped: Vec<std::path::PathBuf> = ctx.input(|input| {
            let files = input.raw.dropped_files.iter();
            files.map(|file| file.path().to_owned()).collect()
        });
        let busy = self.giving.as_ref().is_some_and(|g| g.progress().running);
        if dropped.is_empty() || self.question.is_some() || busy {
            return;
        }
        self.files = true;
        let again = ctx.clone();
        self.giving = Giving::start(dropped, paths::shared_files_dir(), move || {
            again.request_repaint_after(Duration::from_millis(100));
        })
        .ok();
    }

    fn act(&mut self, ctx: &egui::Context, did: Did) {
        match did {
            Did::Copy(code) => {
                if copy(&code) {
                    self.copied = Some(Instant::now());
                    ctx.request_repaint_after(COPIED_FOR);
                }
            }
            Did::Say(message) => {
                match message {
                    WindowToAgent::NewCode => self.confirming = false,
                    WindowToAgent::AlwaysAllow { .. } => self.allowing = None,
                    _ => {}
                }
                self.link.say(message);
            }
            Did::AsAdministrator(act) => {
                self.confirming = false;
                self.allowing = None;
                agent::ask_administrator(act);
            }
            Did::AskForNewCode => self.confirming = true,
            Did::KeepCode => self.confirming = false,
            Did::AskForAlways(key) => self.allowing = Some(key),
            Did::KeepAsking => self.allowing = None,
            // First, so that it counts for what the answer starts.
            Did::AlwaysToo(control, answer) => {
                self.link
                    .say(WindowToAgent::AlwaysAllow { control, on: true });
                self.link.say(answer);
            }
            Did::Files => self.files = true,
            Did::OpenFiles => open_files(),
            Did::NoFiles => {
                self.files = false;
                // Going on in the background is fine; an old result is not news.
                if self.giving.as_ref().is_some_and(|g| !g.progress().running) {
                    self.giving = None;
                }
            }
            Did::AskForServer => self.server = Some(Typing::default()),
            Did::NoServer => self.server = None,
            Did::AskForHelp => {
                self.help = Some(Writing::default());
                self.link.say(WindowToAgent::Reading(true));
            }
            Did::NoHelp => {
                self.help = None;
                self.link.say(WindowToAgent::Reading(false));
            }
            Did::Send(text) => self.send(WindowToAgent::Say { text }),
            Did::Solved => self.send(WindowToAgent::Solved),
            Did::Join(number) => {
                if let (View::State(state, _), Some(typing)) = (self.link.view(), &mut self.server)
                {
                    typing.after = Some(state.joining.attempt);
                    if state.may_accept {
                        self.link.say(WindowToAgent::JoinServer { number });
                    } else {
                        agent::ask_administrator(Act::JoinServer(number));
                    }
                }
            }
        }
    }

    fn send(&mut self, message: WindowToAgent) {
        if let (View::State(state, _), Some(writing)) = (self.link.view(), &mut self.help) {
            writing.after = Some(state.help.attempt);
            self.link.say(message);
        }
    }

    fn screen(&mut self, ui: &mut Ui, view: &View) -> Option<Did> {
        match view {
            View::State(state, at) => {
                if let (Some(ask), Some((_, since))) = (&state.ask, &self.question) {
                    question(ui, state, ask, (*at, *since), &mut self.always)
                } else if let (Some(ask), Some((_, since))) = (&state.screen_ask, &self.question) {
                    screen_question(ui, state, ask, (*at, *since), &mut self.always)
                } else if let Some(control) = self
                    .allowing
                    .and_then(|key| state.controls.iter().find(|c| c.key == key && !c.always))
                {
                    allow_always(ui, state, control)
                } else if self.files {
                    let giving = self.giving.as_ref().map(Giving::progress);
                    files(ui, state, giving.as_ref())
                } else if self.confirming {
                    new_code(ui, state)
                } else if let Some(typing) = &mut self.server {
                    join_server(ui, state, typing)
                } else if let Some(writing) = &mut self.help {
                    self.read = answers(&state.help);
                    help(ui, state, writing)
                } else {
                    let new = answers(&state.help).saturating_sub(self.read);
                    let copied = self.copied.is_some_and(|at| at.elapsed() < COPIED_FOR);
                    everyday(ui, state, copied, new)
                }
            }
            View::NotRunning => {
                look::display(ui, DISPLAY, |ui| {
                    look::title(ui, "Your code");
                    look::number(ui, "– – –");
                });
                look::body(ui, |ui| {
                    look::heading(ui, "Spawn is not running");
                    look::text(
                        ui,
                        "Nobody can connect to this computer now. Restart it. If this \
                         message comes back, run the setup file again.",
                    );
                    ui.add_space(10.0);
                    look::computer(ui, ui.available_height(), false);
                });
                None
            }
            // For a moment only: an empty display rather than words that flash by.
            View::Waiting | View::Replaced | View::Outdated(_) => {
                look::display(ui, DISPLAY, |ui| {
                    look::title(ui, "Your code");
                });
                None
            }
        }
    }
}

/// Height of the display, the same on every screen so nothing jumps.
const DISPLAY: f32 = 150.0;

fn everyday(ui: &mut Ui, state: &DeskState, copied: bool, new: usize) -> Option<Did> {
    let mut did = None;
    look::display(ui, DISPLAY, |ui| {
        ui.horizontal(|ui| {
            look::title(ui, "Your code");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let words = if copied { "Copied" } else { "Copy" };
                if look::button(ui, Kind::OnDisplay, words, 84.0, true).clicked() {
                    did = Some(Did::Copy(state.code.clone()));
                }
            });
        });
        look::number(ui, &state.code);
        look::text(
            ui,
            if state.by_code {
                "Read it to the person who will help you. Nobody new can connect until you accept."
            } else {
                "Read it to your support team."
            },
        );
    });
    look::body(ui, |ui| {
        if let Some(message) = update(ui, state) {
            did = Some(Did::Say(message));
        }
        let (words, more) = summary(state);
        look::heading(ui, &words);
        if let Some(who) = &state.screen_seen_by {
            look::text(ui, &format!("{} sees your screen now.", someone(who)));
        }
        if let Some(more) = more {
            look::text(ui, more);
        }
        if state.controls.is_empty() {
            ui.add_space(10.0);
            look::computer(ui, ui.available_height() - 126.0, state.online);
        } else {
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(ui.available_height() - 114.0)
                .show(ui, |ui| {
                    for control in &state.controls {
                        if let Some(done) = access(ui, control) {
                            did = Some(done);
                        }
                    }
                });
        }
        let width = ui.available_width();
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 24.0;
                if look::link(ui, "Get a new code").clicked() {
                    did = Some(Did::AskForNewCode);
                }
                if state.by_code && look::link(ui, "Join a server").clicked() {
                    did = Some(Did::AskForServer);
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let each = if state.help.to.is_some() {
                    (width - ui.spacing().item_spacing.x) / 2.0
                } else {
                    width
                };
                if look::button(ui, Kind::Plain, "Files", each, true).clicked() {
                    did = Some(Did::Files);
                }
                if state.help.to.is_some() {
                    let (kind, words) = help_button(&state.help, new);
                    if look::button(ui, kind, &words, each, true).clicked() {
                        did = Some(Did::AskForHelp);
                    }
                }
            });
        });
    });
    did
}

/// A new version of Spawn, and how installing it goes. Nothing while there
/// is none: that is not worth a line.
fn update(ui: &mut Ui, state: &DeskState) -> Option<WindowToAgent> {
    let words = update_words(&state.update)?;
    let mut message = None;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_width(ui.available_width() - 124.0);
            ui.add_space(8.0);
            look::text(ui, &words);
        });
        if !matches!(
            state.update.stage,
            UpdateStage::Fetching | UpdateStage::Installing
        ) {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if look::button(ui, Kind::Restore, "Update", 104.0, true).clicked() {
                    message = Some(WindowToAgent::Update);
                }
            });
        }
    });
    look::rule(ui);
    ui.add_space(14.0);
    message
}

fn update_words(update: &Update) -> Option<String> {
    let version = update.version.as_ref()?;
    Some(match update.stage {
        UpdateStage::Idle => format!("Spawn {version} is ready to install."),
        UpdateStage::Fetching => format!("Downloading Spawn {version}…"),
        UpdateStage::Installing => {
            format!("Installing Spawn {version}. This window opens again by itself.")
        }
        UpdateStage::Failed(UpdateProblem::Unreachable) => {
            "The update could not be downloaded. Check the internet connection.".into()
        }
        UpdateStage::Failed(UpdateProblem::NotGenuine) => {
            "The download was not a genuine Spawn, so it was thrown away.".into()
        }
        UpdateStage::Failed(UpdateProblem::Failed) => "The update did not work. Try again.".into(),
        UpdateStage::Off => return None,
    })
}

/// The state in a few words, and what to do about it if anything.
fn summary(state: &DeskState) -> (String, Option<&'static str>) {
    if !state.online {
        return (
            "No internet connection".into(),
            Some("Connect this computer to the internet. Until then nobody can connect to it."),
        );
    }
    let connected: Vec<&ControlState> = state
        .controls
        .iter()
        .filter(|control| control.link == LinkState::Connected)
        .collect();
    match connected.as_slice() {
        [] => ("Nobody is connected".into(), None),
        [one] => (format!("{} is connected", name(one)), None),
        many => (format!("{} people are connected", many.len()), None),
    }
}

fn name(control: &ControlState) -> String {
    match (control.home, control.who.as_str()) {
        (true, _) => "Your support team".into(),
        (false, "") => "Someone".into(),
        (false, who) => who.to_owned(),
    }
}

/// Said of a control machine that is always allowed.
const ALWAYS: &str = "Uses your screen without asking";

/// One control machine with access, the button to end that, and whether it
/// sees the screen without asking.
fn access(ui: &mut Ui, control: &ControlState) -> Option<Did> {
    let mut did = None;
    look::card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width() - 128.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                look::person(ui, &name(control), control.link == LinkState::Connected);
                look::small(ui, &access_words(control));
                if control.always {
                    look::small(ui, ALWAYS);
                }
                if !matches!(control.link, LinkState::Off | LinkState::Removed) {
                    let words = if control.always {
                        "Ask every time again"
                    } else {
                        "Allow without asking"
                    };
                    if look::link(ui, words).clicked() {
                        did = Some(if control.always {
                            Did::Say(WindowToAgent::AlwaysAllow {
                                control: control.key,
                                on: false,
                            })
                        } else {
                            Did::AskForAlways(control.key)
                        });
                    }
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let key = control.key;
                match control.link {
                    LinkState::Off => {
                        if look::button(ui, Kind::Restore, "Allow again", 112.0, true).clicked() {
                            did = Some(Did::Say(WindowToAgent::Reconnect { control: key }));
                        }
                    }
                    LinkState::Removed => {}
                    LinkState::Connecting | LinkState::Waiting | LinkState::Connected => {
                        if look::button(ui, Kind::Danger, "End access", 112.0, true).clicked() {
                            did = Some(Did::Say(WindowToAgent::Disconnect { control: key }));
                        }
                    }
                }
            });
        });
    });
    did
}

fn access_words(control: &ControlState) -> String {
    let words = match (control.link, control.running) {
        (LinkState::Connected, 0) => "Connected",
        (LinkState::Connected, _) => "Working on this computer now",
        (LinkState::Connecting, _) => "Has access, not connected now",
        (LinkState::Waiting, _) if control.server => "Waiting for approval on the server",
        (LinkState::Waiting, _) => "Waiting for them to add this computer",
        (LinkState::Off, _) => "You ended their access",
        (LinkState::Removed, _) => "Setup file no longer valid. Read them your code.",
    };
    if control.home || control.machine.is_empty() || control.link == LinkState::Removed {
        words.to_owned()
    } else {
        format!("{words}, from {}", control.machine)
    }
}

/// Someone asks to connect: shown like an incoming call.
fn question(
    ui: &mut Ui,
    state: &DeskState,
    ask: &AskState,
    (received, since): (Instant, Instant),
    always: &mut bool,
) -> Option<Did> {
    let mut did = None;
    let who = someone(&ask.who);
    look::display(ui, DISPLAY, |ui| {
        look::title(ui, "Request to connect from");
        look::number(ui, &ask.number);
        look::text(ui, &caller(who, &ask.machine));
    });
    look::body(ui, |ui| {
        look::heading(ui, &format!("Let {who} connect?"));
        look::text(
            ui,
            "Accept only if you asked them for help and they tell you the number above.",
        );
        look::text(
            ui,
            "They will be able to open files and change anything on this computer, also while \
             you are away. You can end their access here at any time.",
        );
        always_too(
            ui,
            state,
            always,
            "Also let them use the screen without asking",
        );
        ui.add_space(8.0);
        let armed = since.elapsed() >= ARMED_AFTER;
        if !armed {
            ui.ctx().request_repaint_after(ARMED_AFTER);
        }
        let id = || ask.request_id.clone();
        let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
        ui.horizontal(|ui| {
            if look::button(ui, Kind::Plain, "Decline", half, armed).clicked() {
                did = Some(Did::Say(WindowToAgent::Answer {
                    request_id: id(),
                    accept: false,
                }));
            }
            if look::button(ui, Kind::Main, "Accept", half, armed).clicked() {
                let yes = WindowToAgent::Answer {
                    request_id: id(),
                    accept: true,
                };
                did = Some(if !state.may_accept {
                    Did::AsAdministrator(Act::Accept(id()))
                } else if *always {
                    Did::AlwaysToo(ask.control, yes)
                } else {
                    Did::Say(yes)
                });
            }
        });
        if !state.may_accept {
            look::small(ui, "Windows will ask for an administrator to accept.");
        }
        let left = Duration::from_secs(u64::from(ask.seconds_left))
            .saturating_sub(received.elapsed())
            .as_secs();
        look::small(
            ui,
            &format!("Closes by itself in {}:{:02}", left / 60, left % 60),
        );
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    });
    did
}

/// The question that waits for an answer: connecting comes first.
pub(crate) fn asked(state: &DeskState) -> Option<&RequestId> {
    let screen = state.screen_ask.as_ref().map(|ask| &ask.request_id);
    state.ask.as_ref().map(|ask| &ask.request_id).or(screen)
}

fn someone(who: &str) -> &str {
    if who.is_empty() { "Someone" } else { who }
}

/// The choice to allow somebody for good, for those who may choose that.
fn always_too(ui: &mut Ui, state: &DeskState, always: &mut bool, words: &str) {
    if state.may_accept {
        look::choice(ui, always, words);
    }
}

/// Someone who may connect asks to see the screen.
fn screen_question(
    ui: &mut Ui,
    state: &DeskState,
    ask: &ScreenAsk,
    (received, since): (Instant, Instant),
    always: &mut bool,
) -> Option<Did> {
    let mut did = None;
    let who = someone(&ask.who);
    look::display(ui, DISPLAY, |ui| {
        look::title(ui, "Request to see your screen from");
        look::name(ui, who);
        look::text(ui, "They already have access to this computer.");
    });
    look::body(ui, |ui| {
        look::heading(ui, &format!("Show {who} your screen?"));
        look::text(
            ui,
            "They will see everything on it, so close what is private first. With control they \
             can also use the mouse and keyboard.",
        );
        look::text(
            ui,
            "A bar at the top says so all the time. Press Stop there to end it.",
        );
        always_too(ui, state, always, "Allow them from now on without asking");
        ui.add_space(8.0);
        let armed = since.elapsed() >= ARMED_AFTER;
        if !armed {
            ui.ctx().request_repaint_after(ARMED_AFTER);
        }
        let mut answer = None;
        let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
        ui.horizontal(|ui| {
            if look::button(ui, Kind::Plain, "Only look", half, armed && !*always).clicked() {
                answer = Some(ScreenAnswer::Look);
            }
            if look::button(ui, Kind::Main, "Allow control", half, armed).clicked() {
                answer = Some(ScreenAnswer::Control);
            }
        });
        ui.add_space(8.0);
        let width = ui.available_width();
        if look::button(ui, Kind::Plain, "Decline", width, armed).clicked() {
            answer = Some(ScreenAnswer::No);
        }
        did = answer.map(|answer| {
            let say = WindowToAgent::AnswerScreen {
                request_id: ask.request_id.clone(),
                answer,
            };
            if *always && answer == ScreenAnswer::Control {
                Did::AlwaysToo(ask.control, say)
            } else {
                Did::Say(say)
            }
        });
        let left = u64::from(ask.seconds_left).saturating_sub(received.elapsed().as_secs());
        look::small(
            ui,
            &format!("Closes by itself in {}:{:02}", left / 60, left % 60),
        );
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    });
    did
}

/// May this one really use the screen without asking?
fn allow_always(ui: &mut Ui, state: &DeskState, control: &ControlState) -> Option<Did> {
    let mut did = None;
    let who = name(control);
    look::display(ui, DISPLAY, |ui| {
        look::title(ui, "Allow without asking");
        look::name(ui, &who);
        if !control.machine.is_empty() {
            look::text(ui, &format!("On {}.", control.machine));
        }
    });
    look::body(ui, |ui| {
        look::heading(ui, "Stop asking for them?");
        look::text(ui, allow_words(control));
        look::text(
            ui,
            "The bar at the top still shows whenever they do. You can go back to asking here \
             at any time.",
        );
        if !state.may_accept {
            look::small(ui, "Windows will ask for an administrator.");
        }
        ui.add_space(8.0);
        let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
        ui.horizontal(|ui| {
            if look::button(ui, Kind::Plain, "Keep asking", half, true).clicked() {
                did = Some(Did::KeepAsking);
            }
            if look::button(ui, Kind::Main, "Stop asking", half, true).clicked() {
                did = Some(if state.may_accept {
                    Did::Say(WindowToAgent::AlwaysAllow {
                        control: control.key,
                        on: true,
                    })
                } else {
                    Did::AsAdministrator(Act::AlwaysAllow(control.key))
                });
            }
        });
    });
    did
}

/// Whom it is for: behind a server there can be several people.
fn allow_words(control: &ControlState) -> &'static str {
    if control.server {
        "Everyone who works through that server can then see this computer’s screen and use its \
         mouse and keyboard at any time, also while nobody is here. Others who have access are \
         still asked for."
    } else {
        "They can then see this computer’s screen and use its mouse and keyboard at any time, \
         also while nobody is here. This is for them only, not for anyone else."
    }
}

/// Shows the shared folder in Windows' Explorer.
fn open_files() {
    let folder = paths::shared_files_dir();
    if spawn_core::files::real_folder(&folder).is_ok() {
        let explorer = std::env::var_os("SystemRoot")
            .map_or_else(
                || std::path::PathBuf::from(r"C:\Windows"),
                std::path::PathBuf::from,
            )
            .join("explorer.exe");
        let _ = std::process::Command::new(explorer).arg(folder).spawn();
    }
}

/// Giving files to support, and finding what they sent.
fn files(ui: &mut Ui, state: &DeskState, giving: Option<&Progress>) -> Option<Did> {
    let mut did = None;
    let hovering = ui.input(|input| !input.raw.hovered_files.is_empty());
    let running = giving.is_some_and(|giving| giving.running);
    look::display(ui, DISPLAY, |ui| {
        look::title(ui, "Files");
        look::name(ui, files_title(hovering, giving));
        match giving {
            Some(giving) => {
                look::text(ui, &files_words(giving));
                if giving.running {
                    look::bar(ui, giving.copied, giving.size);
                }
            }
            None => look::text(
                ui,
                "Files and whole folders, from anywhere on this computer.",
            ),
        }
    });
    look::body(ui, |ui| {
        look::heading(ui, "Spawn Files");
        look::text(
            ui,
            if state.controls.is_empty() {
                "What you drop here goes to the folder Spawn Files. Nobody has access to this \
                 computer now, so nobody can fetch it yet."
            } else {
                "What you drop here goes to the folder Spawn Files, where the people who help \
                 you fetch it. What they send you is there too."
            },
        );
        look::small(
            ui,
            "Everyone who uses this computer can open that folder. Delete there what is no \
             longer needed.",
        );
        ui.add_space(8.0);
        let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
        ui.horizontal(|ui| {
            if look::button(ui, Kind::Plain, "Back", half, true).clicked() {
                did = Some(Did::NoFiles);
            }
            let kind = if running { Kind::Plain } else { Kind::Main };
            if look::button(ui, kind, "Open folder", half, true).clicked() {
                did = Some(Did::OpenFiles);
            }
        });
    });
    did
}

fn files_title(hovering: bool, giving: Option<&Progress>) -> &'static str {
    match giving {
        Some(giving) if giving.running => "Copying…",
        _ if hovering => "Let go to add them",
        Some(giving) if giving.done == 0 && giving.failed > 0 => "Not added",
        Some(_) => "Ready for them",
        None => "Drop files here",
    }
}

fn files_words(giving: &Progress) -> String {
    let count = |n: usize| {
        if n == 1 {
            "1 file".to_owned()
        } else {
            format!("{n} files")
        }
    };
    let mut words = if giving.running {
        format!(
            "{} of {}, {} of {}.",
            giving.done,
            count(giving.files),
            size(giving.copied),
            size(giving.size)
        )
    } else if giving.done > 0 {
        format!("{} added, {}.", count(giving.done), size(giving.copied))
    } else if giving.failed == 0 {
        "There was nothing to copy.".to_owned()
    } else {
        String::new()
    };
    if let Some((name, why)) = &giving.first {
        if !words.is_empty() {
            words.push(' ');
        }
        let which = if giving.failed == 1 {
            format!("{name}: ")
        } else {
            format!("{} not added, the first is {name}: ", count(giving.failed))
        };
        words.push_str(&which);
        words.push_str(why);
    }
    words
}

fn size(bytes: u64) -> String {
    for (unit, scale) in [("GB", 1_u64 << 30), ("MB", 1 << 20), ("KB", 1 << 10)] {
        if bytes >= scale {
            return format!("{}.{} {unit}", bytes / scale, bytes % scale * 10 / scale);
        }
    }
    format!("{bytes} bytes")
}

fn caller(who: &str, machine: &str) -> String {
    if machine.is_empty() {
        format!("They say they are {who}.")
    } else {
        format!("They say they are {who}, on {machine}.")
    }
}

/// What the helpers have written, in all of this computer's tickets.
fn answers(help: &Help) -> usize {
    help.tickets
        .iter()
        .flat_map(|ticket| &ticket.messages)
        .filter(|message| message.from.is_some())
        .count()
}

/// The ticket that is not closed, if there is one: at most one is.
fn open_ticket(help: &Help) -> Option<&Ticket> {
    help.tickets
        .iter()
        .find(|ticket| ticket.status != TicketStatus::Closed)
}

fn help_button(help: &Help, new: usize) -> (Kind, String) {
    match (new, open_ticket(help)) {
        (1, _) => (Kind::Main, "Read the answer".into()),
        (2.., _) => (Kind::Main, format!("Read {new} new answers")),
        (_, Some(ticket)) => (
            Kind::Plain,
            format!("Your request, ticket {}", ticket.number),
        ),
        _ => (Kind::Plain, "Ask for help".into()),
    }
}

/// Asking for help, and the conversation about it.
fn help(ui: &mut Ui, state: &DeskState, writing: &mut Writing) -> Option<Did> {
    let mut did = None;
    let help = &state.help;
    let sent = writing
        .after
        .filter(|after| help.attempt > *after)
        .map(|_| help.sent);
    if sent == Some(Some(Ok(()))) {
        // It arrived: the field is for the next message.
        *writing = Writing::default();
    }
    let sending = writing.after.is_some() && !matches!(sent, Some(Some(Err(_))));
    let (who, connected) = match &help.to {
        Some(to) if to.name.is_empty() => ("your support team".to_owned(), to.connected),
        Some(to) => (to.name.clone(), to.connected),
        None => ("someone".to_owned(), false),
    };
    // The newest ticket: also a closed one, so that its answer can be read.
    let ticket = help.tickets.first();
    let open = open_ticket(help).is_some();
    look::display(ui, HELP_DISPLAY, |ui| {
        look::title(ui, &format!("Help from {who}"));
        look::text(ui, &ticket_state(ticket, connected));
    });
    look::body(ui, |ui| {
        let below = 196.0;
        egui::ScrollArea::vertical()
            .max_height((ui.available_height() - below).max(60.0))
            .min_scrolled_height((ui.available_height() - below).max(60.0))
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| match ticket {
                Some(ticket) => {
                    for message in &ticket.messages {
                        look::small(ui, message.from.as_deref().unwrap_or("You"));
                        look::said(ui, &message.text, message.from.is_some());
                        ui.add_space(4.0);
                    }
                }
                None => {
                    look::heading(ui, "What is the problem?");
                    look::text(
                        ui,
                        "Write what happens and what you were doing. They see this and the name of \
                         this computer. Do not write passwords.",
                    );
                }
            });
        let label = look::small(
            ui,
            match (&sent, open) {
                (Some(Some(Err(problem))), _) => help_words(*problem),
                (_, true) => "Your message",
                (_, false) if ticket.is_some() => "Something else? This starts a new request.",
                (_, false) => "Your message",
            },
        );
        look::message_field(ui, &label, &mut writing.text, !sending);
        let gap = ui.spacing().item_spacing.x;
        let third = (ui.available_width() - 2.0 * gap) / 3.0;
        let ready = !sending && connected && !writing.text.trim().is_empty();
        ui.horizontal(|ui| {
            if look::button(ui, Kind::Plain, "Back", third, true).clicked() {
                did = Some(Did::NoHelp);
            }
            if open {
                if look::button(ui, Kind::Plain, "Solved", third, connected && !sending).clicked() {
                    did = Some(Did::Solved);
                }
            } else {
                ui.add_space(third + gap);
            }
            let words = if sending { "Sending…" } else { "Send" };
            if look::button(ui, Kind::Main, words, third, ready).clicked() {
                did = Some(Did::Send(writing.text.clone()));
            }
        });
    });
    did
}

/// Height of the display on the help screen: the conversation needs room.
const HELP_DISPLAY: f32 = 62.0;

fn ticket_state(ticket: Option<&Ticket>, connected: bool) -> String {
    if !connected {
        return "They cannot be reached now. Check this computer’s internet connection.".into();
    }
    match ticket {
        None => "They answer here.".into(),
        Some(ticket) => match (ticket.status, &ticket.taken_by) {
            (TicketStatus::Open, _) => {
                format!(
                    "Ticket {}. It has arrived, they answer here.",
                    ticket.number
                )
            }
            (TicketStatus::InProgress, Some(who)) => {
                format!("Ticket {}. {who} is working on it.", ticket.number)
            }
            (TicketStatus::InProgress, None) => {
                format!("Ticket {}. Someone is working on it.", ticket.number)
            }
            (TicketStatus::Closed, _) => format!("Ticket {} is closed.", ticket.number),
        },
    }
}

fn help_words(problem: TicketProblem) -> &'static str {
    match problem {
        TicketProblem::Text => "Not sent: that is too long. Write at most 2000 characters.",
        TicketProblem::TooMany => "Not sent: that is a lot of messages. Wait a minute.",
        TicketProblem::Unavailable => "Not sent. Try again in a moment.",
        TicketProblem::TooOld => "Not sent: their Spawn is too old for this. Call them instead.",
        TicketProblem::NotConnected => "Not sent: they cannot be reached now.",
    }
}

/// Typing a server's number, and what joining means.
fn join_server(ui: &mut Ui, state: &DeskState, typing: &mut Typing) -> Option<Did> {
    let mut did = None;
    // Only this try's outcome, not that of an earlier one.
    let stage = typing
        .after
        .filter(|after| state.joining.attempt > *after)
        .map(|_| state.joining.stage);
    let working = stage == Some(JoinStage::Working);
    let mut entered = false;
    look::display(ui, DISPLAY, |ui| {
        let label = look::title(ui, "The server’s number");
        if working {
            look::long_number(ui, &typing.number);
        } else {
            let field = look::number_field(ui, &label, &mut typing.number, grouped);
            entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if typing.number.is_empty() && !field.has_focus() {
                field.request_focus();
            }
        }
        look::text(ui, "Twenty digits. Whoever runs the server has them.");
    });
    look::body(ui, |ui| {
        if working {
            look::heading(ui, "Joining…");
            look::text(ui, "This takes a few seconds.");
            return;
        }
        if let Some(JoinStage::Failed(problem)) = stage {
            look::heading(ui, "That did not work");
            look::text(ui, problem_words(problem));
        } else {
            look::heading(ui, "Join a server?");
            look::text(
                ui,
                "Everyone who works through that server will be able to open files and change \
                 anything on this computer, also while you are away.",
            );
            look::text(
                ui,
                "It starts once someone on the server approves this computer. You can end it \
                 here at any time.",
            );
        }
        if !state.may_accept {
            look::small(ui, "Windows will ask for an administrator.");
        }
        ui.add_space(8.0);
        let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
        let complete = typing.number.chars().filter(char::is_ascii_digit).count() == 20;
        ui.horizontal(|ui| {
            if look::button(ui, Kind::Plain, "Cancel", half, true).clicked() {
                did = Some(Did::NoServer);
            }
            if look::button(ui, Kind::Main, "Join server", half, complete).clicked()
                || (entered && complete)
            {
                did = Some(Did::Join(typing.number.clone()));
            }
        });
    });
    did
}

/// The digits in groups of four, as the server shows them.
fn grouped(typed: &str) -> String {
    let digits: Vec<char> = typed
        .chars()
        .filter(char::is_ascii_digit)
        .take(20)
        .collect();
    let groups: Vec<String> = digits
        .chunks(4)
        .map(|group| group.iter().collect())
        .collect();
    groups.join(" ")
}

fn problem_words(problem: JoinProblem) -> &'static str {
    match problem {
        JoinProblem::NotANumber => "A server’s number has 20 digits.",
        JoinProblem::Unknown => {
            "No server has that number. Check the digits, and that the server is switched on."
        }
        JoinProblem::NoDirectory => {
            "Spawn could not look the number up. Check the internet connection and try again."
        }
        JoinProblem::Off => "Finding servers is turned off on this computer.",
        JoinProblem::Unreachable => "The server does not answer. Try again in a moment.",
        JoinProblem::Refused => {
            "The server removed this computer before. Get a new code first, then join again."
        }
        JoinProblem::TooMany => {
            "Too many people have access to this computer. End someone’s access first."
        }
    }
}

/// Do they really want a new code?
fn new_code(ui: &mut Ui, state: &DeskState) -> Option<Did> {
    let mut did = None;
    look::display(ui, DISPLAY, |ui| {
        look::title(ui, "Your code now");
        look::number(ui, &state.code);
    });
    look::body(ui, |ui| {
        look::heading(ui, "Get a new code?");
        look::text(
            ui,
            "Everyone who can connect to this computer now loses their access, and this code \
             stops working. To connect again they need the new code, and you have to accept.",
        );
        if !state.may_accept {
            look::small(ui, "Windows will ask for an administrator.");
        }
        ui.add_space(8.0);
        let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
        ui.horizontal(|ui| {
            if look::button(ui, Kind::Plain, "Keep this code", half, true).clicked() {
                did = Some(Did::KeepCode);
            }
            if look::button(ui, Kind::Main, "Get a new code", half, true).clicked() {
                did = Some(if state.may_accept {
                    Did::Say(WindowToAgent::NewCode)
                } else {
                    Did::AsAdministrator(Act::NewCode)
                });
            }
        });
    });
    did
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(home: bool, link: LinkState) -> ControlState {
        ControlState {
            key: PublicKeyBytes::from([1; 32]),
            who: if home { "" } else { "alex" }.into(),
            machine: if home { "" } else { "ALEX-PC" }.into(),
            home,
            server: false,
            link,
            running: 0,
            always: false,
        }
    }

    fn state(controls: Vec<ControlState>) -> DeskState {
        DeskState {
            code: "813 542 116".into(),
            online: true,
            by_code: true,
            controls,
            may_accept: true,
            ..DeskState::default()
        }
    }

    #[test]
    fn the_summary_says_who_is_connected() {
        assert_eq!(summary(&state(Vec::new())).0, "Nobody is connected");
        let home = control(true, LinkState::Connected);
        let alex = control(false, LinkState::Connected);
        assert_eq!(
            summary(&state(vec![home.clone()])).0,
            "Your support team is connected"
        );
        assert_eq!(
            summary(&state(vec![
                control(true, LinkState::Waiting),
                alex.clone()
            ]))
            .0,
            "alex is connected"
        );
        assert_eq!(
            summary(&state(vec![home, alex])).0,
            "2 people are connected"
        );
        let mut offline = state(Vec::new());
        offline.online = false;
        let (words, more) = summary(&offline);
        assert!(words.contains("No internet") && more.is_some());
    }

    #[test]
    fn an_update_is_offered_only_when_there_is_one() {
        let mut now = Update::default();
        assert_eq!(update_words(&now), None);
        now.stage = UpdateStage::Failed(UpdateProblem::Unreachable);
        assert_eq!(update_words(&now), None, "looking in vain is no news");
        now.version = Some("9.1.0".into());
        now.stage = UpdateStage::Idle;
        assert_eq!(
            update_words(&now).unwrap(),
            "Spawn 9.1.0 is ready to install."
        );
        now.stage = UpdateStage::Failed(UpdateProblem::NotGenuine);
        assert!(update_words(&now).unwrap().contains("thrown away"));
    }

    #[test]
    fn the_help_button_says_what_there_is() {
        use spawn_proto::TicketMessage;
        let message = |from: Option<&str>| TicketMessage {
            from: from.map(str::to_owned),
            text: "x".into(),
            at: 0,
        };
        let mut help = Help::default();
        assert_eq!(help_button(&help, 0).1, "Ask for help");
        help.tickets = vec![Ticket {
            number: 4,
            status: TicketStatus::InProgress,
            taken_by: Some("jordan".into()),
            messages: vec![message(None), message(Some("jordan"))],
        }];
        assert_eq!(answers(&help), 1);
        assert_eq!(
            help_button(&help, 1),
            (Kind::Main, "Read the answer".into())
        );
        assert_eq!(help_button(&help, 0).1, "Your request, ticket 4");
        assert!(ticket_state(help.tickets.first(), true).contains("jordan is working"));
        assert!(ticket_state(help.tickets.first(), false).contains("internet"));
        help.tickets[0].status = TicketStatus::Closed;
        assert_eq!(help_button(&help, 0).1, "Ask for help");
    }

    #[test]
    fn a_servers_number_is_grouped_as_it_is_typed() {
        assert_eq!(grouped("48210"), "4821 0");
        let whole = "4821 0937 5516 2240 7713";
        assert_eq!(grouped("4821-0937-5516-2240-7713-99"), whole);
        assert_eq!(grouped(whole), whole);
        let mut server = control(false, LinkState::Waiting);
        server.server = true;
        server.who = "OFFICE".into();
        assert_eq!(name(&server), "OFFICE");
        assert!(access_words(&server).starts_with("Waiting for approval on the server"));
    }

    /// Digit by digit, as a person types: the spaces that appear in between
    /// must not put a digit in the wrong place.
    #[test]
    fn a_number_typed_digit_by_digit_arrives_in_order() {
        let ctx = egui::Context::default();
        look::apply(&ctx);
        let mut typing = Typing::default();
        let state = state(Vec::new());
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                focused: true,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, look::SIZE)),
                ..egui::RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let _ = join_server(ui, &state, &mut typing);
            });
            // Nothing is drawn here.
            output.textures_delta.clear();
            typing.number.clone()
        };
        frame(Vec::new());
        frame(Vec::new());
        for digit in "48210937551622407713".chars() {
            frame(vec![egui::Event::Text(digit.to_string())]);
        }
        assert_eq!(frame(Vec::new()), "4821 0937 5516 2240 7713");
    }

    /// Draws one screen with these events; what the person did there.
    fn draw(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        mut screen: impl FnMut(&mut Ui) -> Option<Did>,
    ) -> Option<Did> {
        let input = egui::RawInput {
            events,
            focused: true,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, look::SIZE)),
            ..egui::RawInput::default()
        };
        let mut did = None;
        let mut output = ctx.run_ui(input, |ui| did = screen(ui).or(did.take()));
        output.textures_delta.clear();
        did
    }

    /// Everything a screen offers, by going through it with Tab and Space.
    fn offered(mut screen: impl FnMut(&mut Ui) -> Option<Did>) -> Vec<Did> {
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let ctx = egui::Context::default();
        look::apply(&ctx);
        draw(&ctx, Vec::new(), &mut screen);
        let mut found = Vec::new();
        for _ in 0..12 {
            draw(&ctx, vec![key(egui::Key::Tab)], &mut screen);
            found.extend(draw(&ctx, vec![key(egui::Key::Space)], &mut screen));
        }
        found
    }

    /// Proposed for the user's guards: allowing for good always needs a
    /// choice of its own, and never goes with *Only look* or *Decline*.
    #[test]
    fn allowing_for_good_is_never_a_side_effect() {
        let long_ago = Instant::now().checked_sub(ARMED_AFTER * 2).unwrap();
        let ask = ScreenAsk {
            request_id: RequestId::from("s_1"),
            control: PublicKeyBytes::from([2; 32]),
            who: "alex".into(),
            seconds_left: 50,
        };
        let state = state(Vec::new());
        for chosen in [false, true] {
            let did = offered(|ui| {
                let mut always = chosen;
                let times = (Instant::now(), long_ago);
                screen_question(ui, &state, &ask, times, &mut always)
            });
            assert!(!did.is_empty());
            for did in did {
                match did {
                    Did::AlwaysToo(key, WindowToAgent::AnswerScreen { answer, .. }) => {
                        assert!(chosen && key == ask.control && answer == ScreenAnswer::Control);
                    }
                    Did::Say(WindowToAgent::AnswerScreen { answer, .. }) => {
                        assert!(!chosen || answer == ScreenAnswer::No, "{answer:?}");
                    }
                    other => panic!("{other:?}"),
                }
            }
        }
    }

    #[test]
    fn somebody_who_is_always_allowed_can_be_seen_and_stopped() {
        let mut alex = control(false, LinkState::Connected);
        let offer = |alex: &ControlState| offered(|ui| access(ui, alex));
        assert!(offer(&alex).contains(&Did::AskForAlways(alex.key)));
        alex.always = true;
        assert!(offer(&alex).contains(&Did::Say(WindowToAgent::AlwaysAllow {
            control: alex.key,
            on: false
        })));
    }

    #[test]
    fn the_files_screen_says_how_it_goes() {
        let mut giving = Progress {
            running: true,
            files: 3,
            size: 5 << 20,
            done: 1,
            copied: 1 << 20,
            ..Progress::default()
        };
        assert_eq!(files_words(&giving), "1 of 3 files, 1.0 MB of 5.0 MB.");
        giving.running = false;
        giving.failed = 2;
        giving.first = Some(("a.txt".into(), "The disk is full."));
        assert_eq!(
            files_words(&giving),
            "1 file added, 1.0 MB. 2 files not added, the first is a.txt: The disk is full."
        );
    }

    #[test]
    fn a_running_command_and_the_machine_are_shown() {
        let mut alex = control(false, LinkState::Connected);
        assert_eq!(access_words(&alex), "Connected, from ALEX-PC");
        alex.running = 2;
        assert!(access_words(&alex).starts_with("Working on this computer now"));
        for link in [LinkState::Off, LinkState::Removed, LinkState::Waiting] {
            assert!(!access_words(&control(true, link)).contains("ALEX"));
        }
    }
}
