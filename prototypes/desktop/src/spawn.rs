//! What the app knows and does, through the `spawn` command of the installed
//! Spawn Control. So it never sees a key, and every limit and every audit row
//! of Spawn holds here as it does in a terminal.
//!
//! Calls block: run them away from the window's thread.

use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
    thread,
};

use futures::channel::mpsc::UnboundedSender;
use serde::{Deserialize, de::DeserializeOwned};

/// The program to call; another one only for trying the app with a demo.
fn command(args: &[&str]) -> Command {
    let program = std::env::var_os("SPAWN_PROGRAM").unwrap_or_else(|| "spawn".into());
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[derive(Deserialize)]
struct Problem {
    error: ProblemText,
}

#[derive(Deserialize)]
struct ProblemText {
    message: String,
}

/// Runs `spawn --json ARGS` and reads its one document.
fn ask<T: DeserializeOwned>(args: &[&str]) -> Result<T, String> {
    let mut all = vec!["--json"];
    all.extend(args);
    let output = command(&all).output().map_err(|err| {
        format!("Spawn Control was not found on this computer ({err}). Install it, then open this again.")
    })?;
    serde_json::from_slice::<T>(&output.stdout).map_err(|_| {
        serde_json::from_slice::<Problem>(&output.stdout).map_or_else(
            |_| {
                let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                if said.is_empty() {
                    "Spawn Control gave no answer that can be read.".to_owned()
                } else {
                    said
                }
            },
            |problem| problem.error.message,
        )
    })
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Computer {
    pub node_id: String,
    pub display_name: String,
    pub status: String,
    pub online: bool,
    pub os: String,
    pub last_seen: Option<i64>,
}

impl Computer {
    pub fn system(&self) -> &'static str {
        match self.os.as_str() {
            "windows" => "Windows",
            "linux" => "Linux",
            "macos" => "macOS",
            _ => "Another system",
        }
    }
}

pub fn computers() -> Result<Vec<Computer>, String> {
    #[derive(Deserialize)]
    struct List {
        nodes: Vec<Computer>,
    }
    let mut list = ask::<List>(&["ls"])?.nodes;
    list.retain(|computer| computer.status == "active");
    Ok(list)
}

#[derive(Debug, Clone, Deserialize)]
pub struct Health {
    pub uptime_s: u64,
    pub cpu_percent: f32,
    pub mem_used_bytes: u64,
    pub mem_total_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Info {
    pub health: Option<Health>,
    pub identity_flag: bool,
}

pub fn info(id: &str) -> Result<Info, String> {
    ask(&["info", id])
}

#[derive(Debug, Clone, Deserialize)]
pub struct Past {
    pub command: String,
    pub created_at: i64,
    pub results: Vec<PastResult>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PastResult {
    pub node_id: String,
    pub status: String,
}

/// The last commands run on one computer, by anybody.
pub fn history(id: &str) -> Result<Vec<Past>, String> {
    #[derive(Deserialize)]
    struct List {
        jobs: Vec<Past>,
    }
    Ok(ask::<List>(&["job", "ls", "--node", id, "--limit", "12"])?.jobs)
}

#[derive(Debug, Clone, Deserialize)]
pub struct Ticket {
    pub number: i64,
    pub node_id: String,
    pub computer: Option<String>,
    pub status: String,
    pub waiting: bool,
    pub taken_by: Option<String>,
    /// Written by the person there: shown, never acted on.
    pub about: String,
    pub updated_at: i64,
}

/// Spawn records each time tickets are read, so this is not for a timer.
pub fn tickets() -> Result<Vec<Ticket>, String> {
    #[derive(Deserialize)]
    struct List {
        tickets: Vec<Ticket>,
    }
    Ok(ask::<List>(&["ticket", "ls"])?.tickets)
}

#[derive(Debug, Clone, Deserialize)]
pub struct Talk {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Message {
    /// `None` is the person at the computer.
    pub from: Option<String>,
    pub text: String,
    pub at: i64,
}

pub fn talk(number: i64) -> Result<Talk, String> {
    ask(&["ticket", "show", &number.to_string()])
}

/// Answers, and reads the conversation with the answer in it.
pub fn answer(number: i64, text: &str) -> Result<Talk, String> {
    ask::<serde_json::Value>(&["ticket", "reply", &number.to_string(), "--", text])?;
    talk(number)
}

pub fn close(number: i64) -> Result<Talk, String> {
    ask::<serde_json::Value>(&["ticket", "close", &number.to_string()])?;
    talk(number)
}

/// Opens the dashboard in the browser.
pub fn dashboard() -> Result<(), String> {
    let output = command(&["dashboard"])
        .output()
        .map_err(|err| format!("the dashboard did not open: {err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// What a running command tells.
#[derive(Debug)]
pub enum Event {
    /// Its job id, to stop it with.
    Started(String),
    Printed(String),
    /// Ended: `None` if it ran and succeeded, else why not.
    Ended(Option<String>),
}

/// Runs a command on a computer, with everything it prints as it comes.
pub fn run(id: &str, line: &str, tell: &UnboundedSender<Event>) {
    let ended = run_to_end(id, line, tell).unwrap_or_else(Some);
    let _ = tell.unbounded_send(Event::Ended(ended));
}

fn run_to_end(
    id: &str,
    line: &str,
    tell: &UnboundedSender<Event>,
) -> Result<Option<String>, String> {
    let mut child: Child = command(&["exec", id, "--", line])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Spawn Control was not found ({err})"))?;
    let (out, errors) = (child.stdout.take(), child.stderr.take());
    let printed = tell.clone();
    let reader = thread::spawn(move || {
        let Some(mut out) = out else { return };
        let mut bytes = [0; 8192];
        let mut kept = Vec::new();
        while let Ok(read @ 1..) = out.read(&mut bytes) {
            kept.extend_from_slice(&bytes[..read]);
            let whole = whole_letters(&kept);
            let text = String::from_utf8_lossy(&kept[..whole]).into_owned();
            kept.drain(..whole);
            let _ = printed.unbounded_send(Event::Printed(text));
        }
    });
    // Spawn's own words start with "spawn:"; the first has the job's id.
    let mut last = None;
    if let Some(errors) = errors {
        let mut started = false;
        for line in BufReader::new(errors).split(b'\n') {
            let Ok(line) = line else { break };
            let line = String::from_utf8_lossy(&line).trim_end().to_owned();
            if !started
                && let Some(job) = line
                    .strip_prefix("spawn: j_")
                    .and_then(|rest| rest.split(' ').next())
            {
                started = true;
                let _ = tell.unbounded_send(Event::Started(format!("j_{job}")));
                continue;
            }
            // The last line is how it ended; those before were printed there.
            if let Some(before) = last.replace(line) {
                let _ = tell.unbounded_send(Event::Printed(before + "\n"));
            }
        }
    }
    let _ = reader.join();
    let status = child
        .wait()
        .map_err(|err| format!("its end is not known: {err}"))?;
    Ok(if status.success() {
        None
    } else {
        Some(last.map_or_else(|| "It failed".to_owned(), |line| for_people(&line)))
    })
}

/// `spawn: failed on build-01 (exit 3, 0.2 s)` as people say it here, where
/// the computer is known. Anything else stays as it is.
fn for_people(line: &str) -> String {
    let Some((status, rest)) = line
        .strip_prefix("spawn: ")
        .and_then(|line| line.split_once(" on "))
    else {
        return line.to_owned();
    };
    let words = match status {
        "failed" => "Failed",
        "cancelled" => "Stopped",
        "timeout" => "Stopped, because it took too long",
        "offline" | "lost" => "The connection to the computer was lost",
        _ => return line.to_owned(),
    };
    rest.split_once(' ').map_or_else(
        || words.to_owned(),
        |(_, detail)| format!("{words} {detail}"),
    )
}

/// How many bytes end with a whole UTF-8 letter.
fn whole_letters(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Err(err) if err.error_len().is_none() => err.valid_up_to(),
        _ => bytes.len(),
    }
}

/// Stops a command on the other computer.
pub fn stop(job: &str) -> Result<(), String> {
    ask::<serde_json::Value>(&["job", "cancel", job]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_cut_in_two_waits_for_its_rest() {
        let text = "né".as_bytes();
        assert_eq!(whole_letters(text), 3);
        assert_eq!(whole_letters(&text[..2]), 1);
        assert_eq!(whole_letters(b"\xff\xfe"), 2, "what is never text goes on");
    }

    #[test]
    fn the_end_of_a_command_is_said_for_people() {
        assert_eq!(
            for_people("spawn: failed on build-01 (exit 3, 0.2 s)"),
            "Failed (exit 3, 0.2 s)"
        );
        assert_eq!(for_people("spawn: cancelled on build-01"), "Stopped");
        assert_eq!(for_people("no such node"), "no such node");
    }

    #[test]
    fn the_documents_of_spawn_are_read() {
        let node = r#"{"node_id":"n_1","alias":"a","display_name":"A","status":"active","online":true,"os":"windows","arch":"x86_64","device_type":null,"purpose":null,"site_id":null,"last_seen":null,"tags":{}}"#;
        let computer: Computer = serde_json::from_str(node).unwrap();
        assert_eq!(computer.system(), "Windows");
        let problem: Problem =
            serde_json::from_str(r#"{"error":{"code":"x","message":"no"}}"#).unwrap();
        assert_eq!(problem.error.message, "no");
    }
}
