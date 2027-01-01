//! The dashboard's pages as data, for the desktop app.
//!
//! The app signs in with a one-time link, as a browser does, and asks for the
//! same addresses with `Accept: application/json`. It sends the same forms
//! with the same anti-forgery value, and a change is answered with the same
//! redirect. So there is one door, with one set of checks, for both.
//!
//! Texts are ready to show. What people wrote, models answered and computers
//! printed is untrusted: text, never instructions.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Gives each type here the same derives.
macro_rules! data {
    ($($(#[$about:meta])* pub $kind:ident $name:ident { $($body:tt)* })*) => {$(
        $(#[$about])*
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        pub $kind $name { $($body)* }
    )*};
}

data! {
/// What every page carries: who is signed in, and what they are offered.
pub struct Frame {
    /// The page's title.
    pub title: String,
    /// The user's name.
    pub user: String,
    /// Goes back with every form (`csrf`), and with a file in the header
    /// `X-Spawn-Csrf`.
    pub csrf: String,
    /// The server's name, on a server.
    pub place: Option<String>,
    /// This controller can join a server.
    pub can_join: bool,
    /// Offer the page with the controllers of this server.
    pub controllers: bool,
    /// Tickets that are not closed; absent for those who may not read them.
    pub tickets: Option<i64>,
    /// Offer the assistant.
    pub assistant: bool,
    /// A new version of Spawn that this person may install.
    pub update: Option<String>,
}

/// A state in words.
pub struct State {
    /// For people.
    pub words: String,
    /// `live`, `busy`, `off` or `bad`.
    pub class: String,
}

/// Something went wrong: what, and what to do next. Any page may answer with
/// it, with the HTTP status that fits.
pub struct Problem {
    /// What happened.
    pub title: String,
    /// What to do.
    pub message: String,
}

/// A computer in the list.
pub struct Computer {
    /// Node id.
    pub id: String,
    /// What people here call it.
    pub name: String,
    /// Its system, and who uses it.
    pub detail: String,
    /// Connected or not.
    pub state: State,
    /// Its nine-digit code.
    pub code: String,
    /// When it asked to be connected.
    pub since: String,
    /// Somebody there has an open ticket.
    pub asks: bool,
    /// How its kind is drawn: `portable`, `screen`, `box`, `window`, `board`.
    pub drawing: String,
    /// How it is doing, while it is connected.
    pub load: Option<Load>,
}

/// How busy a computer is.
pub struct Load {
    /// Of its processor, 0 to 100.
    pub cpu_percent: u8,
    /// Of its memory, 0 to 100.
    pub memory_percent: u8,
    /// Seconds since it started.
    pub uptime_s: u64,
}

/// `/`
pub struct Home {
    /// Around the page.
    pub frame: Frame,
    /// Why the code that was sent led nowhere.
    pub error: Option<String>,
    /// May connect computers.
    pub can_connect: bool,
    /// Computers that wait to be connected.
    pub waiting: Vec<Computer>,
    /// The others, connected ones first.
    pub computers: Vec<Computer>,
}

/// `/calls/{id}`: a computer is being called. Once accepted, the answer is a
/// redirect to its page.
pub struct Call {
    /// Around the page.
    pub frame: Frame,
    /// The call.
    pub id: String,
    /// The code that was typed.
    pub code: String,
    /// What happens now, or why it ended.
    pub heading: String,
    /// What to do.
    pub detail: String,
    /// The number the person sees beside the question.
    pub number: String,
    /// The question is on their screen.
    pub ringing: bool,
    /// It ended without access.
    pub finished: bool,
}

/// A value to choose, and its label.
pub struct Choice {
    /// Goes back with the form.
    pub value: String,
    /// For people.
    pub label: String,
}

/// `/connect/{id}`: a computer that waits to be confirmed.
pub struct Confirm {
    /// Around the page.
    pub frame: Frame,
    /// Node id.
    pub id: String,
    /// Its code, to compare.
    pub code: String,
    /// What it calls itself.
    pub hostname: String,
    /// Its system.
    pub system: String,
    /// When it asked.
    pub since: String,
    /// Its key's fingerprint.
    pub fingerprint: String,
    /// The name to offer.
    pub name: String,
    /// Kinds of computers.
    pub device_types: Vec<Choice>,
    /// What computers are for.
    pub purposes: Vec<Choice>,
    /// Why it was not connected.
    pub error: Option<String>,
}

/// How a computer is doing.
pub struct Vitals {
    /// Processor in use.
    pub cpu: String,
    /// Memory in use.
    pub memory: String,
    /// Switched on for.
    pub uptime: String,
}

/// An open ticket of a computer.
pub struct Asks {
    /// Ticket id.
    pub ticket: String,
    /// The first message (untrusted text).
    pub about: String,
}

/// The Spawn on a computer is older than this one.
pub struct OldSpawn {
    /// The command that updates it; absent if it is too old for that.
    pub command: Option<String>,
}

/// A name and a value.
pub struct Fact {
    /// What it is.
    pub name: String,
    /// What it says.
    pub value: String,
}

/// A command in a list.
pub struct Job {
    /// Job id.
    pub id: String,
    /// The command line.
    pub command: String,
    /// Where it ran.
    pub computers: String,
    /// Who ran it.
    pub who: String,
    /// When, in words.
    pub when: String,
    /// How it stands, or ended.
    pub state: State,
}

/// `/computers/{id}`
pub struct ComputerPage {
    /// Around the page.
    pub frame: Frame,
    /// Node id.
    pub id: String,
    /// What people here call it.
    pub name: String,
    /// Connected or not.
    pub state: State,
    /// Its hardware changed since it was added.
    pub identity_flag: bool,
    /// While it is connected.
    pub vitals: Option<Vitals>,
    /// May run commands on it.
    pub can_run: bool,
    /// May ask to see its screen.
    pub can_see: bool,
    /// May move files.
    pub can_move: bool,
    /// May ask for access again.
    pub can_call: bool,
    /// May remove it.
    pub can_remove: bool,
    /// May rename it.
    pub can_rename: bool,
    /// Somebody there asks for help.
    pub asks: Option<Asks>,
    /// Its Spawn can or should be updated.
    pub old_spawn: Option<OldSpawn>,
    /// The version of its Spawn.
    pub agent_ver: String,
    /// Who uses it.
    pub owner: String,
    /// Why the command that was sent did not run.
    pub error: Option<String>,
    /// Shells to choose from.
    pub shells: Vec<Choice>,
    /// The last commands; absent for those who may not read them.
    pub recent: Option<Vec<Job>>,
    /// More about it.
    pub facts: Vec<Fact>,
}

/// `/activity?before=…`
pub struct Activity {
    /// Around the page.
    pub frame: Frame,
    /// Newest first.
    pub jobs: Vec<Job>,
    /// Pass as `before` for older ones.
    pub older: Option<String>,
}

/// A computer's part of a command.
pub struct JobPart {
    /// Node id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// How it stands, or ended.
    pub state: State,
    /// Still running.
    pub running: bool,
    /// How long it took.
    pub took: Option<String>,
    /// Output beyond 10 MB was not kept.
    pub truncated: bool,
}

/// `/activity/{id}`. What it prints comes as plain text, while it runs, from
/// `/activity/{id}/output?computer=…&stream=stdout` (or `stderr`).
pub struct JobPage {
    /// Around the page.
    pub frame: Frame,
    /// Job id.
    pub id: String,
    /// The command line.
    pub command: String,
    /// Who ran it.
    pub who: String,
    /// When, in words.
    pub when: String,
    /// It runs and may be stopped.
    pub can_stop: bool,
    /// One per computer.
    pub parts: Vec<JobPart>,
}

/// A ticket in the list.
pub struct Ticket {
    /// Ticket id.
    pub id: String,
    /// Its number.
    pub number: i64,
    /// The first message (untrusted text).
    pub about: String,
    /// The computer's name.
    pub computer: String,
    /// When something last happened.
    pub when: String,
    /// New, taken, answered or closed.
    pub state: State,
}

/// `/tickets`
pub struct Tickets {
    /// Around the page.
    pub frame: Frame,
    /// Longest waiting first.
    pub open: Vec<Ticket>,
    /// The last closed ones.
    pub closed: Vec<Ticket>,
}

/// One message of a ticket.
pub struct Said {
    /// Who wrote it.
    pub who: String,
    /// It is from the person at the computer.
    pub person: bool,
    /// The text (untrusted).
    pub text: String,
    /// When, in words.
    pub when: String,
}

/// `/tickets/{id}`
pub struct TicketPage {
    /// Around the page.
    pub frame: Frame,
    /// Ticket id.
    pub id: String,
    /// Its number.
    pub number: i64,
    /// The computer's name.
    pub computer: String,
    /// Its node id, unless it was removed.
    pub computer_id: Option<String>,
    /// New, taken, answered or closed.
    pub state: State,
    /// The conversation.
    pub said: Vec<Said>,
    /// Not closed.
    pub is_open: bool,
    /// May answer.
    pub can_answer: bool,
    /// May take it.
    pub can_take: bool,
}

/// A drive or folder to start from.
pub struct Place {
    /// For people.
    pub name: String,
    /// Its path, percent-encoded for a query.
    pub path: String,
    /// The folder shown is in it.
    pub here: bool,
}

/// A file or folder.
pub struct FileRow {
    /// Its name.
    pub name: String,
    /// Its path, percent-encoded for a query.
    pub path: String,
    /// It is a folder.
    pub folder: bool,
    /// Size and age.
    pub detail: String,
}

/// `/computers/{id}/files?folder=…`
pub struct Files {
    /// Around the page.
    pub frame: Frame,
    /// Node id.
    pub id: String,
    /// The computer's name.
    pub name: String,
    /// Where files go that are sent now, percent-encoded for a query.
    pub folder: String,
    /// The same for people.
    pub path: String,
    /// It is the folder *Spawn Files*, which the person there sees.
    pub shared: bool,
    /// One folder up, percent-encoded for a query.
    pub parent: Option<String>,
    /// Drives to start from.
    pub places: Vec<Place>,
    /// What is in it.
    pub rows: Vec<FileRow>,
    /// There is more than is listed.
    pub more: bool,
    /// Why the folder cannot be shown.
    pub error: Option<String>,
}

/// The answer to a file that was sent and arrived.
pub struct FileSaved {
    /// Where it is on that computer.
    pub path: String,
}

/// Words in a line of an answer.
pub struct Span {
    /// The text.
    pub text: String,
    /// It matters.
    pub strong: bool,
    /// It is code.
    pub code: bool,
}

/// A model to choose, and where the conversation goes.
pub struct ModelChoice {
    /// Model id, for the form.
    pub id: String,
    /// For people.
    pub words: String,
    /// Offered first.
    pub chosen: bool,
}

/// A conversation in the list.
pub struct ChatRow {
    /// Conversation id.
    pub id: String,
    /// Its title.
    pub title: String,
    /// When it was last used.
    pub when: String,
}

/// `/assistant`
pub struct Assistant {
    /// Around the page.
    pub frame: Frame,
    /// Models to choose from.
    pub models: Vec<ModelChoice>,
    /// Newest first.
    pub chats: Vec<ChatRow>,
    /// May set up models.
    pub can_set_up: bool,
    /// Why the message that was sent was not taken.
    pub error: Option<String>,
}

/// What the model does now.
pub struct ChatNow {
    /// What it has written so far.
    pub words: Vec<Block>,
    /// The command that runs: the computer, and the command line.
    pub runs: Option<(String, String)>,
    /// It was told to stop.
    pub stopping: bool,
}

/// A command that waits for a person.
pub struct Held {
    /// Goes back with *Run* or *Do not run* (`held`), so that no other
    /// command is decided.
    pub id: String,
    /// The computer's name.
    pub computer: String,
    /// The command line.
    pub command: String,
    /// Why it waits.
    pub why: String,
}

/// `/assistant/{id}`
pub struct Chat {
    /// Around the page.
    pub frame: Frame,
    /// Conversation id.
    pub id: String,
    /// Its title.
    pub title: String,
    /// The conversation, oldest first.
    pub parts: Vec<Part>,
    /// While the model works.
    pub working: Option<ChatNow>,
    /// A command waits for a person.
    pub held: Option<Held>,
    /// Why it stopped.
    pub note: Option<String>,
    /// All conversations.
    pub chats: Vec<ChatRow>,
    /// Models to go on with.
    pub models: Vec<ModelChoice>,
    /// May set up models.
    pub can_set_up: bool,
    /// Why the message that was sent was not taken.
    pub error: Option<String>,
}

/// A model that is set up.
pub struct Model {
    /// Model id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Where it answers.
    pub address: String,
    /// The provider's name for it; empty until one is chosen.
    pub model: String,
    /// It has an API key, which is never shown.
    pub has_key: bool,
}

/// `/assistant/models`
pub struct Models {
    /// Around the page.
    pub frame: Frame,
    /// Set up already.
    pub models: Vec<Model>,
    /// To add one from: the value for the form, and a label. `other` takes
    /// an address.
    pub providers: Vec<Choice>,
    /// Why it was not added.
    pub error: Option<String>,
}

/// `/assistant/models/{id}`: what a provider offers.
pub struct Offers {
    /// Around the page.
    pub frame: Frame,
    /// Model id.
    pub id: String,
    /// The provider's host.
    pub host: String,
    /// The one in use; may be empty.
    pub chosen: String,
    /// To choose from.
    pub offers: Vec<Choice>,
}

/// `/add`: setup files this Spawn can make.
pub struct Add {
    /// Around the page.
    pub frame: Frame,
    /// For Windows, from `/add/windows`.
    pub windows: bool,
    /// For Linux, from `/add/linux`.
    pub linux: bool,
}

/// The server this controller works through.
pub struct Joined {
    /// Its name.
    pub heading: String,
    /// Its twenty-digit number.
    pub number: String,
    /// This controller's own code, which the server shows.
    pub code: String,
    /// How it stands.
    pub state: State,
    /// What to do.
    pub detail: String,
    /// Its computers can be opened (`/server/open`).
    pub can_open: bool,
}

/// `/server`
pub struct Server {
    /// Around the page.
    pub frame: Frame,
    /// Joined, or joining.
    pub joined: Option<Joined>,
    /// The number that was typed.
    pub number: String,
    /// Why it did not join.
    pub error: Option<String>,
}

/// A controller of a server.
pub struct Controller {
    /// Controller id.
    pub id: String,
    /// Who uses it.
    pub who: String,
    /// The computer.
    pub machine: String,
    /// Its code, to compare.
    pub code: String,
    /// When it asked.
    pub since: String,
}

/// `/controllers`
pub struct Controllers {
    /// Around the page.
    pub frame: Frame,
    /// This server's number.
    pub number: String,
    /// To be approved.
    pub waiting: Vec<Controller>,
    /// At work.
    pub approved: Vec<Controller>,
    /// Turned away or removed.
    pub removed: Vec<Controller>,
}

/// `/update`
pub struct Update {
    /// Around the page.
    pub frame: Frame,
    /// The version that runs.
    pub installed: String,
    /// The new one, if there is one.
    pub version: Option<String>,
    /// Where to read about it.
    pub notes: Option<String>,
    /// It is being installed.
    pub working: bool,
    /// Why the last try failed.
    pub problem: Option<String>,
}
}

/// A part of a model's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Block {
    /// Lines of text.
    Text(Vec<Span>),
    /// A heading.
    Heading(Vec<Span>),
    /// Code, as it is.
    Code(String),
    /// A list, numbered from `first` if that is given.
    List {
        /// The first number.
        first: Option<u32>,
        /// The items.
        items: Vec<Vec<Span>>,
    },
    /// A table.
    Table {
        /// Names of the columns.
        head: Vec<Vec<Span>>,
        /// Row by row, cell by cell.
        rows: Vec<Vec<Vec<Span>>>,
    },
}

/// A part of a conversation with the assistant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// What the person wrote.
    Person(String),
    /// What the model answered (untrusted).
    Model(Vec<Block>),
    /// What it looked at.
    Looked(String),
    /// A command it ran, or that was not run.
    Command {
        /// The computer's name.
        computer: String,
        /// The command line.
        command: String,
        /// How it ended.
        state: State,
        /// Why it was not run; may be empty.
        note: String,
        /// Job id, if it ran.
        job: Option<String>,
        /// What it printed (untrusted).
        output: String,
        /// Its errors (untrusted).
        errors: String,
    },
}

/// Every page, for the published schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[allow(missing_docs, reason = "each type says what it is")]
pub enum Page {
    Activity(Activity),
    Add(Add),
    Assistant(Assistant),
    Call(Call),
    Chat(Chat),
    Computer(ComputerPage),
    Confirm(Confirm),
    Controllers(Controllers),
    FileSaved(FileSaved),
    Files(Files),
    Home(Home),
    Job(JobPage),
    Models(Models),
    Offers(Offers),
    Problem(Problem),
    Server(Server),
    Ticket(TicketPage),
    Tickets(Tickets),
    Update(Update),
}
