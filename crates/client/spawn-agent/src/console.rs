//! `spawn-agent accept` and the other commands for a terminal, for computers
//! without a Spawn window (Linux, servers). The agent checks who may do what;
//! this program only asks it.

use std::io::{self, IsTerminal, Write};

use spawn_core::{
    identity::connect_code,
    ipc::{self as channel, Address},
};
use spawn_proto::{
    PublicKeyBytes, TicketProblem,
    ipc::{
        AgentToWindow, AskState, ClientKind, ControlState, DeskState, IPC_VER, JoinProblem,
        JoinStage, LinkState, UpdateProblem, UpdateStage, WindowToAgent,
    },
    read_frame, write_frame,
};
use tokio::sync::mpsc;

/// Shows requests and asks for answers until the terminal is closed.
///
/// # Errors
/// A message for the person at the terminal.
pub async fn accept(address: &Address) -> Result<(), String> {
    let gone = "Spawn Agent stopped. Start it again, then run this command again.";
    let stream = open(address).await?;
    let (mut read, mut write) = tokio::io::split(stream);
    let hello = WindowToAgent::Hello {
        ipc_ver: IPC_VER,
        kind: ClientKind::Console,
    };
    write_frame(&mut write, &hello)
        .await
        .map_err(|_| gone.to_owned())?;

    // Reading frames and reading lines each get a task of their own:
    // neither may be interrupted halfway.
    let (heard, mut messages) = mpsc::channel(8);
    tokio::spawn(async move {
        while let Ok(Some(message)) = read_frame::<_, AgentToWindow>(&mut read).await {
            if heard.send(message).await.is_err() {
                return;
            }
        }
    });
    let (typed, mut lines) = mpsc::channel::<String>(1);
    std::thread::spawn(move || {
        for line in io::stdin().lines() {
            let Ok(line) = line else { return };
            if typed.blocking_send(line).is_err() {
                return;
            }
        }
    });

    let mut shown: Option<DeskState> = None;
    loop {
        tokio::select! {
            message = messages.recv() => match message {
                None => return Err(gone.to_owned()),
                Some(AgentToWindow::State(state)) => {
                    if let Some(text) = news(shown.as_ref(), &state) {
                        print!("{text}");
                        let _ = io::stdout().flush();
                    }
                    shown = Some(state);
                }
                Some(AgentToWindow::AdminNeeded) => {
                    println!("Only an administrator of this computer can accept.");
                }
                Some(AgentToWindow::Outdated) => {
                    return Err("Spawn Agent was updated. Run this command again.".to_owned());
                }
                Some(AgentToWindow::Replaced) => return Ok(()),
            },
            line = lines.recv() => {
                // End of input: nobody can answer here any more.
                let Some(line) = line else { return Ok(()) };
                let ask = shown.as_ref().and_then(|state| state.ask.as_ref());
                let (Some(ask), Some(accept)) = (ask, yes_or_no(&line)) else {
                    if ask.is_some() {
                        print!("Type yes or no: ");
                        let _ = io::stdout().flush();
                    }
                    continue;
                };
                let answer = WindowToAgent::Answer {
                    request_id: ask.request_id.clone(),
                    accept,
                };
                write_frame(&mut write, &answer)
                    .await
                    .map_err(|_| gone.to_owned())?;
            }
        }
    }
}

/// `spawn-agent end-access`: ends everyone's access, or only that of the one
/// with `number`; for `main`.
///
/// # Errors
/// A message for the person at the terminal.
pub fn end_access(number: Option<&str>) -> Result<String, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| err.to_string())?
        .block_on(end_access_at(&Address::installed(), number))
}

/// Has the agent at `address` end the access of everyone, or of the one with
/// `number`, and waits until it did. Their connection closes, which stops
/// what they are running.
///
/// # Errors
/// As [`end_access`]. With a number nobody here has, nobody loses access.
pub async fn end_access_at(address: &Address, number: Option<&str>) -> Result<String, String> {
    let gone = || {
        "Spawn Agent stopped before it answered. Start it again, then run this command again."
            .to_owned()
    };
    let mut stream = open(address).await?;
    let hello = WindowToAgent::Hello {
        ipc_ver: IPC_VER,
        kind: ClientKind::Console,
    };
    write_frame(&mut stream, &hello).await.map_err(|_| gone())?;
    let mut ending: Option<(Vec<PublicKeyBytes>, String)> = None;
    loop {
        let state = match read_frame::<_, AgentToWindow>(&mut stream).await {
            Ok(Some(AgentToWindow::State(state))) => state,
            Ok(Some(AgentToWindow::Outdated)) => {
                return Err("Spawn Agent was updated. Run this command again.".into());
            }
            _ => return Err(gone()),
        };
        let Some((keys, ended)) = &ending else {
            let chosen = who_to_end(&state, number)?;
            if chosen.is_empty() {
                return Ok("Nobody has access to this computer.".into());
            }
            for control in &chosen {
                let control = control.key;
                write_frame(&mut stream, &WindowToAgent::Disconnect { control })
                    .await
                    .map_err(|_| gone())?;
            }
            ending = Some((
                chosen.iter().map(|control| control.key).collect(),
                ended_words(&chosen, state.by_code),
            ));
            continue;
        };
        if !with_access(&state).any(|control| keys.contains(&control.key)) {
            return Ok(ended.clone());
        }
    }
}

/// Those who have access, connected at the moment or not.
fn with_access(state: &DeskState) -> impl Iterator<Item = &ControlState> {
    state
        .controls
        .iter()
        .filter(|control| !matches!(control.link, LinkState::Off | LinkState::Removed))
}

/// Everyone with access, or the one with `number`, however it is grouped.
fn who_to_end<'a>(
    state: &'a DeskState,
    number: Option<&str>,
) -> Result<Vec<&'a ControlState>, String> {
    let everyone: Vec<_> = with_access(state).collect();
    let Some(number) = number.filter(|_| !everyone.is_empty()) else {
        return Ok(everyone);
    };
    let digits = |text: &str| text.replace([' ', '-'], "");
    let one: Vec<_> = everyone
        .iter()
        .copied()
        .filter(|control| digits(&connect_code(&control.key)) == digits(number))
        .collect();
    if one.is_empty() {
        return Err(format!(
            "Nobody with that number has access, so nothing changed. These have access:\n{}",
            list(&everyone)
        ));
    }
    Ok(one)
}

fn ended_words(ended: &[&ControlState], by_code: bool) -> String {
    let again = if !by_code {
        "To let your support team in again, run their setup file again."
    } else if cfg!(windows) {
        "To let someone in again, open the Spawn window and read them your code."
    } else {
        "To let someone in again, run `sudo spawn-agent accept` and read them your code."
    };
    format!(
        "Access ended, and commands they were running are stopped:\n{}\n{again}",
        list(ended)
    )
}

fn list(controls: &[&ControlState]) -> String {
    let lines: Vec<String> = controls
        .iter()
        .map(|control| {
            let who = match (control.who.as_str(), control.home) {
                ("", true) => "Your support team",
                ("", false) => "Someone",
                (who, _) => who,
            };
            let what = if control.server {
                " (server)".to_owned()
            } else if control.machine.is_empty() {
                String::new()
            } else {
                format!(" on {}", control.machine)
            };
            format!("  {}  {who}{what}", connect_code(&control.key))
        })
        .collect();
    lines.join("\n")
}

/// `spawn-agent join`: joins the server with `number`; for `main`.
///
/// # Errors
/// A message for the person at the terminal.
pub fn join(number: &str) -> Result<String, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| err.to_string())?
        .block_on(join_at(&Address::installed(), number))
}

/// Asks the agent at `address` to join the server with `number`, and waits
/// for the outcome.
///
/// # Errors
/// As [`join`].
pub async fn join_at(address: &Address, number: &str) -> Result<String, String> {
    let gone = || "Spawn Agent stopped. Start it again, then try again.".to_owned();
    let mut stream = open(address).await?;
    let hello = WindowToAgent::Hello {
        ipc_ver: IPC_VER,
        kind: ClientKind::Console,
    };
    write_frame(&mut stream, &hello).await.map_err(|_| gone())?;
    let mut before = None;
    loop {
        match read_frame::<_, AgentToWindow>(&mut stream).await {
            Ok(Some(AgentToWindow::State(state))) => match (before, state.joining) {
                (None, now) => {
                    before = Some(now.attempt);
                    let number = number.to_owned();
                    write_frame(&mut stream, &WindowToAgent::JoinServer { number })
                        .await
                        .map_err(|_| gone())?;
                }
                (Some(before), now) if now.attempt > before => match now.stage {
                    JoinStage::Working => {}
                    JoinStage::Joined => {
                        return Ok(format!(
                            "Joined. Someone on the server now has to approve this computer. \
                             They\nsee its code, {}.",
                            state.code
                        ));
                    }
                    JoinStage::Failed(problem) => return Err(problem_words(problem).to_owned()),
                },
                _ => {}
            },
            Ok(Some(AgentToWindow::AdminNeeded)) => {
                return Err("Only an administrator of this computer can join a server.".into());
            }
            Ok(Some(AgentToWindow::Outdated)) => {
                return Err("Spawn Agent was updated. Run this command again.".into());
            }
            _ => return Err(gone()),
        }
    }
}

/// `spawn-agent help-me`: sends `text` to whoever looks after this computer;
/// for `main`.
///
/// # Errors
/// A message for the person at the terminal.
pub fn help_me(text: &str) -> Result<String, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| err.to_string())?
        .block_on(help_me_at(&Address::installed(), text))
}

/// Sends `text` through the agent at `address`, and waits until it arrived.
///
/// # Errors
/// As [`help_me`].
pub async fn help_me_at(address: &Address, text: &str) -> Result<String, String> {
    let gone = || "Spawn Agent stopped. Start it again, then try again.".to_owned();
    let mut stream = open(address).await?;
    let hello = WindowToAgent::Hello {
        ipc_ver: IPC_VER,
        kind: ClientKind::Console,
    };
    write_frame(&mut stream, &hello).await.map_err(|_| gone())?;
    let mut before = None;
    loop {
        let Ok(Some(AgentToWindow::State(state))) =
            read_frame::<_, AgentToWindow>(&mut stream).await
        else {
            return Err(gone());
        };
        let Some(before) = before else {
            before = Some(state.help.attempt);
            let text = text.to_owned();
            write_frame(&mut stream, &WindowToAgent::Say { text })
                .await
                .map_err(|_| gone())?;
            continue;
        };
        if state.help.attempt == before {
            continue;
        }
        match state.help.sent {
            None => {}
            Some(Ok(())) => {
                let number = state.help.tickets.first().map_or(0, |ticket| ticket.number);
                return Ok(format!("Sent. This is ticket {number}."));
            }
            Some(Err(problem)) => return Err(ticket_words(problem).to_owned()),
        }
    }
}

/// `spawn-agent update`: installs the newest version if there is one; for
/// `main`.
///
/// # Errors
/// A message for the person at the terminal.
pub fn update() -> Result<String, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| err.to_string())?
        .block_on(update_at(&Address::installed()))
}

/// Has the agent at `address` look for a new version and install it. Returns
/// once setup runs, which then restarts the agent.
///
/// # Errors
/// As [`update`].
pub async fn update_at(address: &Address) -> Result<String, String> {
    let gone = || "Spawn Agent stopped. Start it again, then try again.".to_owned();
    let mut stream = open(address).await?;
    let hello = WindowToAgent::Hello {
        ipc_ver: IPC_VER,
        kind: ClientKind::Console,
    };
    write_frame(&mut stream, &hello).await.map_err(|_| gone())?;
    let mut looks = None;
    let mut started = false;
    loop {
        let state = match read_frame::<_, AgentToWindow>(&mut stream).await {
            Ok(Some(AgentToWindow::State(state))) => state,
            Ok(Some(_)) => return Err(gone()),
            // Setup has stopped the agent already.
            _ if started => return Ok("Installing. Spawn restarts in a moment.".into()),
            _ => return Err(gone()),
        };
        let now = &state.update;
        let Some(before) = looks else {
            if now.stage == UpdateStage::Off {
                return Err("Updates are turned off on this computer (agent.conf).".into());
            }
            looks = Some(now.looks);
            write_frame(&mut stream, &WindowToAgent::LookForUpdate)
                .await
                .map_err(|_| gone())?;
            continue;
        };
        if now.looks == before {
            continue;
        }
        match (now.stage, &now.version) {
            (UpdateStage::Failed(problem), _) => return Err(update_words(problem).to_owned()),
            (UpdateStage::Installing, Some(version)) => {
                return Ok(format!(
                    "Installing version {version}. Spawn restarts in a moment."
                ));
            }
            (UpdateStage::Idle, None) => {
                return Ok(format!("Version {} is the newest.", state.version));
            }
            (UpdateStage::Idle, Some(_)) if !started => {
                started = true;
                write_frame(&mut stream, &WindowToAgent::Update)
                    .await
                    .map_err(|_| gone())?;
            }
            _ => {}
        }
    }
}

/// Why there was no update, and what to do.
fn update_words(problem: UpdateProblem) -> &'static str {
    match problem {
        UpdateProblem::Unreachable => {
            "New versions cannot be reached. Check the internet connection and try again."
        }
        UpdateProblem::NotGenuine => {
            "What was downloaded is not a genuine release of Spawn, so it was thrown away."
        }
        UpdateProblem::Failed => "The update could not be installed. The agent's log says why.",
    }
}

/// Why nothing was sent, and what to do.
fn ticket_words(problem: TicketProblem) -> &'static str {
    match problem {
        TicketProblem::Text => "Write between 1 and 2000 characters.",
        TicketProblem::TooMany => "That is a lot of messages. Wait a minute, then try again.",
        TicketProblem::Unavailable => "That did not work. Try again in a moment.",
        TicketProblem::TooOld => "Their Spawn is an older version that cannot receive this yet.",
        TicketProblem::NotConnected => {
            "Nobody who could help is connected. Read them your code: `spawn-agent code`."
        }
    }
}

/// Why no server was joined, and what to do.
fn problem_words(problem: JoinProblem) -> &'static str {
    match problem {
        JoinProblem::NotANumber => "A server's number has 20 digits.",
        JoinProblem::Unknown => {
            "No server has that number. Check the digits, and that the server is on."
        }
        JoinProblem::NoDirectory => {
            "The directory that finds servers does not answer. Check the internet connection."
        }
        JoinProblem::Off => {
            "Finding servers is turned off on this computer (code_directory in agent.conf)."
        }
        JoinProblem::Unreachable => "The server does not answer. Try again in a moment.",
        JoinProblem::Refused => {
            "The server removed this computer before. Get a new code in the Spawn window first."
        }
        JoinProblem::TooMany => "Too many people have access to this computer already.",
    }
}

async fn open(address: &Address) -> Result<impl channel::Stream + use<>, String> {
    channel::connect(address).await.map_err(|err| {
        if err.kind() == io::ErrorKind::PermissionDenied {
            if cfg!(windows) {
                "Open a terminal as administrator and run this again.".to_owned()
            } else {
                "Run this with sudo.".to_owned()
            }
        } else {
            "Spawn Agent is not running on this computer.".to_owned()
        }
    })
}

/// Runs [`accept`] on its own small runtime; for `main`.
///
/// # Errors
/// As [`accept`].
pub fn run() -> Result<(), String> {
    if !io::stdin().is_terminal() {
        return Err("Run this in a terminal: it asks you before anyone gets in.".to_owned());
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| err.to_string())?
        .block_on(accept(&Address::installed()))
}

/// Accepting needs a whole word: a stray key gives nobody access.
fn yes_or_no(line: &str) -> Option<bool> {
    match line.trim().to_lowercase().as_str() {
        "yes" => Some(true),
        "no" | "n" => Some(false),
        _ => None,
    }
}

fn question(ask: &AskState) -> String {
    let who = if ask.who.is_empty() {
        "Someone"
    } else {
        &ask.who
    };
    let from = if ask.machine.is_empty() {
        String::new()
    } else {
        format!(" on {}", ask.machine)
    };
    format!(
        "\n{who}{from} asks to connect to this computer.\n\
         Their number is {}. Compare it with what they tell you.\n\
         They will be able to run any command on this computer, until you end their access.\n\
         Accept? Type yes or no: ",
        ask.number
    )
}

/// What to print when the state changed, if anything.
fn news(before: Option<&DeskState>, now: &DeskState) -> Option<String> {
    let asked = |state: Option<&DeskState>| {
        state
            .and_then(|state| state.ask.as_ref())
            .map(|ask| ask.request_id.clone())
    };
    let mut text = String::new();
    if before.is_none() {
        text = format!(
            "This computer's code: {}\n\
             Read it to the person who will help you, and leave this open. Ctrl+C stops it.\n",
            now.code
        );
        if !now.by_code {
            text.push_str(
                "Connecting by code is off here: only the control machine this computer\n\
                 was set up for can ask.\n",
            );
        }
    }
    if asked(before) != asked(Some(now)) {
        match &now.ask {
            Some(ask) => text.push_str(&question(ask)),
            None => text.push_str("\nThe request has ended.\n"),
        }
    }
    for control in &now.controls {
        let was = before
            .and_then(|state| state.controls.iter().find(|other| other.key == control.key))
            .map(|other| other.link);
        if control.link == LinkState::Connected && was != Some(LinkState::Connected) {
            let who = if control.who.is_empty() {
                "Your support team"
            } else {
                &control.who
            };
            text.push_str(&format!("{who} is connected.\n"));
        }
    }
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use spawn_proto::RequestId;

    fn asking() -> DeskState {
        DeskState {
            code: "813 542 116".into(),
            online: true,
            by_code: true,
            ask: Some(AskState {
                request_id: RequestId::from("r_1"),
                control: spawn_proto::PublicKeyBytes::from([1; 32]),
                who: "alex".into(),
                machine: "ALEX-PC".into(),
                number: "204 118 733".into(),
                seconds_left: 120,
            }),
            ..DeskState::default()
        }
    }

    #[test]
    fn only_a_whole_yes_accepts() {
        for line in ["yes", " YES ", "Yes\r"] {
            assert_eq!(yes_or_no(line), Some(true), "{line:?}");
        }
        for line in ["", "y", "yess", "ok", "yes please"] {
            assert_eq!(yes_or_no(line), None, "{line:?}");
        }
        assert_eq!(yes_or_no("no"), Some(false));
    }

    #[test]
    fn a_request_is_announced_once_with_what_it_means() {
        let quiet = DeskState {
            ask: None,
            ..asking()
        };
        let first = news(None, &quiet).unwrap();
        assert!(first.contains("813 542 116") && !first.contains("Accept?"));
        let text = news(Some(&quiet), &asking()).unwrap();
        for part in ["alex on ALEX-PC", "204 118 733", "any command", "yes or no"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert_eq!(news(Some(&asking()), &asking()), None);
        assert!(news(Some(&asking()), &quiet).unwrap().contains("ended"));
    }

    fn control(key: u8, who: &str, link: LinkState) -> ControlState {
        ControlState {
            key: PublicKeyBytes::from([key; 32]),
            who: who.into(),
            machine: String::new(),
            home: who.is_empty(),
            server: false,
            link,
            running: 0,
            always: false,
        }
    }

    #[test]
    fn ending_access_is_for_everyone_or_for_exactly_one() {
        let state = DeskState {
            controls: vec![
                control(1, "", LinkState::Connected),
                // Not connected now, but could be at any moment.
                control(2, "alex", LinkState::Connecting),
                control(3, "kim", LinkState::Waiting),
                control(4, "old", LinkState::Off),
                control(5, "older", LinkState::Removed),
            ],
            ..DeskState::default()
        };
        let names = |number: Option<&str>| {
            who_to_end(&state, number)
                .map(|chosen| chosen.iter().map(|c| c.who.clone()).collect::<Vec<_>>())
        };
        assert_eq!(names(None).unwrap(), ["", "alex", "kim"]);
        let number = connect_code(&state.controls[1].key);
        for typed in [number.clone(), number.replace(' ', "")] {
            assert_eq!(names(Some(&typed)).unwrap(), ["alex"], "{typed}");
        }
        // A wrong or partial number ends nothing, and shows the right ones.
        for wrong in ["", "1", &number[..7]] {
            let message = names(Some(wrong)).unwrap_err();
            assert!(message.contains("nothing changed"), "{message}");
            assert!(message.contains(&number) && message.contains("Your support team"));
            assert!(!message.contains("old"), "{message}");
        }
        assert!(
            who_to_end(&DeskState::default(), Some("1"))
                .unwrap()
                .is_empty()
        );
    }
}
