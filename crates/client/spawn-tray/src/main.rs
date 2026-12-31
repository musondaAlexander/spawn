//! `spawn-tray`: what the person at a computer sees of Spawn (SPAWN.md
//! §4.2). It holds no keys and runs no commands: it shows what the agent on
//! this computer does and passes on the person's answers. The agent decides
//! who may do what.
//!
//! One program, installed as `spawn-window.exe`:
//! - started normally: the **window** with the connect code, who has
//!   access, and the question when someone wants to connect;
//! - `--background`: the **icon** near the clock, which opens the window
//!   when someone asks;
//! - `--screen <pipe>`: started by the agent when somebody may see the
//!   screen, to capture it;
//! - with an agent and a join code appended (a node setup file): the
//!   **setup**, a window that installs both.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod agent;
#[cfg(windows)]
mod give;
#[cfg(windows)]
mod icon;
#[cfg(windows)]
mod look;
#[cfg(windows)]
mod screen;
#[cfg(windows)]
mod setup;
#[cfg(windows)]
mod window;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use std::path::PathBuf;

    use spawn_core::ipc::Address;
    use spawn_proto::RequestId;

    let mut address = Address::installed();
    let mut background = false;
    let mut words = Vec::new();
    let mut elevated_request = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--background" => background = true,
            agent::STARTED_FOR => {
                let _ = args.next();
            }
            // Another agent's channel, for testing.
            "--channel" => address = Address::custom(&args.next().unwrap_or_default()),
            "--screen" => return exit(screen::run(&args.next().unwrap_or_default())),
            "--elevated-request" => elevated_request = args.next().map(PathBuf::from),
            _ => words.push(arg),
        }
    }
    let code = match (words.first().map(String::as_str), elevated_request) {
        // The copies of this program that Windows runs as administrator.
        // Also an update by an administrator, without a window.
        (Some("install"), request) => setup::install(request.as_deref()),
        (Some("accept"), Some(_)) => words.get(1).map_or(2, |id| {
            agent::act_as_administrator(&address, agent::Act::Accept(RequestId(id.clone())))
        }),
        (Some("new-code"), Some(_)) => agent::act_as_administrator(&address, agent::Act::NewCode),
        (Some("always-allow"), Some(_)) => words
            .get(1)
            .and_then(|key| spawn_core::join::parse_key(key))
            .map_or(2, |key| {
                agent::act_as_administrator(&address, agent::Act::AlwaysAllow(key))
            }),
        (Some("join-server"), Some(_)) => words.get(1).map_or(2, |number| {
            agent::act_as_administrator(&address, agent::Act::JoinServer(number.clone()))
        }),
        (Some(_), _) => 2,
        (None, _) if background => icon::run(address),
        (None, _) if setup::is_setup_file() => setup::run(),
        (None, _) => window::run(address),
    };
    exit(code)
}

#[cfg(windows)]
fn exit(code: i32) -> std::process::ExitCode {
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}

#[cfg(not(windows))]
fn main() {
    println!(
        "The Spawn window is for Windows. Here, run `spawn-agent code` to see this\n\
         computer's code, `sudo spawn-agent accept` to answer requests to connect, and\n\
         `sudo spawn-agent end-access` to end all access."
    );
}
