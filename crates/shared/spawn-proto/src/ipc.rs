//! Agent ⇄ window messages on one computer (SPAWN.md §4.1): a named pipe on
//! Windows, a Unix socket elsewhere. The window holds no keys and cannot run
//! commands: it shows what the agent does and passes on the person's
//! answers. The agent decides, by who is asking, what each of them may do.

use serde::{Deserialize, Serialize};

use crate::{
    bytes::PublicKeyBytes,
    ids::RequestId,
    tickets::{Ticket, TicketProblem},
};

/// Version of these messages. Agent and window are installed together; one
/// that is still running after an update is told to restart.
pub const IPC_VER: u16 = 6;

/// What kind of program is connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientKind {
    /// The window, open in front of the person.
    Window,
    /// The icon near the clock: opens a window when someone asks to connect.
    Icon,
    /// `spawn-agent accept` in a terminal.
    Console,
}

/// Sent by the window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowToAgent {
    /// First message.
    Hello {
        /// [`IPC_VER`].
        ipc_ver: u16,
        /// What is connecting.
        kind: ClientKind,
    },
    /// The person answered a request to connect. Accepting needs an
    /// administrator.
    Answer {
        /// The request.
        request_id: RequestId,
        /// Accept or decline.
        accept: bool,
    },
    /// End a control machine's access now. Anyone at the computer may.
    Disconnect {
        /// The control machine.
        control: PublicKeyBytes,
    },
    /// Let the control machine this computer was set up for connect again
    /// after [`WindowToAgent::Disconnect`].
    Reconnect {
        /// The control machine.
        control: PublicKeyBytes,
    },
    /// Get a new code: a new key, and nobody has access any more. Needs an
    /// administrator.
    NewCode,
    /// Join the server with this number (server edition): once somebody on
    /// it approves this computer, it has access. Needs an administrator.
    JoinServer {
        /// The server's number, as typed.
        number: String,
    },
    /// Ask for help, or add to what was asked. Anyone at the computer may.
    Say {
        /// What the person wrote.
        text: String,
    },
    /// What they asked for help with is solved. Anyone at the computer may.
    Solved,
    /// The person looks at their tickets now, or has stopped to: they are
    /// kept fresh meanwhile.
    Reading(bool),
    /// Look for a new version now.
    LookForUpdate,
    /// Install the new version that was found. Anyone at the computer may:
    /// it can only be the newest release, checked by its signature.
    Update,
    /// The person answered whether somebody may see the screen. Anyone in
    /// front of it may: whoever asks can run commands here already.
    AnswerScreen {
        /// The question.
        request_id: RequestId,
        /// What they allow.
        answer: ScreenAnswer,
    },
    /// Let this control machine see and control the screen without asking
    /// from now on, or ask again. Turning it on needs an administrator;
    /// anyone at the computer may turn it off. For one that is asking for
    /// access, it counts from when it is accepted.
    AlwaysAllow {
        /// The control machine.
        control: PublicKeyBytes,
        /// Without asking.
        on: bool,
    },
}

/// What a person allows somebody who asks to see the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenAnswer {
    /// Nothing.
    No,
    /// Seeing it.
    Look,
    /// Seeing it, and using the mouse and keyboard.
    Control,
}

/// Sent by the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(
    clippy::large_enum_variant,
    reason = "sent one at a time, never kept in numbers"
)]
pub enum AgentToWindow {
    /// The state now; sent after `Hello` and on every change.
    State(DeskState),
    /// The last request needs an administrator; nothing was changed.
    AdminNeeded,
    /// The same person opened another window; this one should close.
    Replaced,
    /// Another version is installed now; start again from the installed file.
    Outdated,
}

/// What a window shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeskState {
    /// The connect code (`813 542 116`).
    pub code: String,
    /// The computer can be reached: it has an internet connection.
    pub online: bool,
    /// Other people's control machines can ask by code.
    pub by_code: bool,
    /// Who has access, the one this computer was set up for first.
    pub controls: Vec<ControlState>,
    /// Someone is asking to connect.
    pub ask: Option<AskState>,
    /// This person may give access (is an administrator).
    pub may_accept: bool,
    /// Windows this person has open, so the icon opens only one.
    pub windows: u32,
    /// The latest try to join a server.
    pub joining: Joining,
    /// Asking for help.
    pub help: Help,
    /// The version of the installed Spawn.
    pub version: String,
    /// A new version, or why there is none to be had.
    pub update: Update,
    /// Someone asks to see the screen of the person this is sent to.
    pub screen_ask: Option<ScreenAsk>,
    /// Who sees the screen now.
    pub screen_seen_by: Option<String>,
}

/// Someone asking to see the screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenAsk {
    /// For the answer.
    pub request_id: RequestId,
    /// The control machine that asks.
    pub control: PublicKeyBytes,
    /// The name they gave.
    pub who: String,
    /// Seconds left to answer when this was sent.
    pub seconds_left: u32,
}

/// Keeping Spawn up to date, as a window shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Update {
    /// The new version there is (`0.4.0`).
    pub version: Option<String>,
    /// What happens now.
    pub stage: UpdateStage,
    /// Counts the looks since the agent started, so that somebody who asked
    /// for one knows when it is over.
    pub looks: u32,
}

/// How far an update is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateStage {
    /// Nothing: with a version, it can be installed.
    #[default]
    Idle,
    /// Fetching and checking it.
    Fetching,
    /// Setup runs; the agent restarts in a moment.
    Installing,
    /// The last try did not work.
    Failed(UpdateProblem),
    /// Updates are turned off here.
    Off,
}

/// Why an update did not work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateProblem {
    /// The releases cannot be reached.
    Unreachable,
    /// What came is not a release of Spawn's: it was thrown away.
    NotGenuine,
    /// It could not be saved or run.
    Failed,
}

/// Asking for help, as a window shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Help {
    /// Who would get it: the server this computer joined, else whoever has
    /// access. `None` if there is nobody.
    pub to: Option<Helper>,
    /// This computer's latest tickets there, newest first.
    pub tickets: Vec<Ticket>,
    /// Counts what was sent, so that a window knows its own message from an
    /// earlier one.
    pub attempt: u32,
    /// How the last one went; `None` while it is on its way.
    pub sent: Option<Result<(), TicketProblem>>,
}

/// Who gets a request for help.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Helper {
    /// Their name; empty for the control machine of the setup file.
    pub name: String,
    /// Whether they can be reached now.
    pub connected: bool,
}

/// A try to join a server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Joining {
    /// Counts the tries since the agent started, so that a window knows its
    /// own from an earlier one.
    pub attempt: u32,
    /// How it goes.
    pub stage: JoinStage,
}

/// How far a try to join a server is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum JoinStage {
    /// Finding and calling the server.
    #[default]
    Working,
    /// Joined: the server is among the controls now.
    Joined,
    /// Nothing changed.
    Failed(JoinProblem),
}

/// Why joining a server failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JoinProblem {
    /// Not twenty digits.
    NotANumber,
    /// No server has this number.
    Unknown,
    /// The directory that finds servers does not answer.
    NoDirectory,
    /// Finding servers is turned off on this computer.
    Off,
    /// The server does not answer, or cannot now.
    Unreachable,
    /// The server removed this computer before, so it needs a new code.
    Refused,
    /// Too many control machines have access already.
    TooMany,
}

/// A control machine with access.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlState {
    /// Its public key.
    pub key: PublicKeyBytes,
    /// Who asked for access; empty for the control machine this computer
    /// was set up for. A claim, shown as such.
    pub who: String,
    /// Its machine name; may be empty.
    pub machine: String,
    /// The control machine of the setup file.
    pub home: bool,
    /// A server this computer joined; `who` is then its name.
    pub server: bool,
    /// Its connection.
    pub link: LinkState,
    /// Commands it is running here now.
    pub running: u32,
    /// It sees and controls the screen without asking.
    pub always: bool,
}

/// The connection to a control machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkState {
    /// Trying to reach it.
    Connecting,
    /// Reached; it has not accepted this computer yet.
    Waiting,
    /// Connected: it can run commands now.
    Connected,
    /// The person ended its access.
    Off,
    /// It removed this computer, or its setup file no longer works.
    Removed,
}

/// Someone asking to connect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskState {
    /// For the answer.
    pub request_id: RequestId,
    /// The control machine that asks.
    pub control: PublicKeyBytes,
    /// The user name they gave.
    pub who: String,
    /// The machine name they gave.
    pub machine: String,
    /// Their control machine's own number, derived from its proven key: the
    /// person can compare it with what the caller reads out.
    pub number: String,
    /// Seconds left to answer when this was sent.
    pub seconds_left: u32,
}
