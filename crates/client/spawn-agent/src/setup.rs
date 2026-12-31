//! A setup file installs the agent: run it (double-click on Windows, `sudo`
//! on Linux) and it does everything below. HUMAN-EYES PATH: it changes
//! system settings and handles an enrolment token.
//!
//! There are two kinds. A **node setup file**, made by a control machine,
//! carries a join code and joins that machine. The public **client setup
//! file** carries none: the computer only gets a code, and nobody has access
//! until a person here accepts them. Run on a computer that is already set
//! up, the client file updates the program and changes no access.
//!
//! 1. Reads the join code appended to this file (the control machine's key,
//!    relay and address hints, enrolment token), if there is one.
//! 2. Copies the agent *without* the join code to Program Files
//!    (`/usr/local/bin`), so the token never stays in the installed program.
//! 3. Writes `agent.conf`, and the token to `enroll.token` in the data
//!    directory (readable only by the system and administrators / root),
//!    unless the node is already enrolled with the same control machine.
//! 4. Registers and starts the agent service; the service enrols, deletes
//!    the token file, and connects once an admin approves the node.
//! 5. On Windows, installs the Spawn window that came with it (a node setup
//!    file made by the window's program): in the Start menu as "Spawn", and
//!    its icon near the clock for everyone who signs in.
//! 6. Waits briefly to report the outcome, and ends with the computer's
//!    connect code for the person to read out to support.

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use spawn_core::{
    bundle::Bundle,
    conf::Conf,
    install::{self, Invoker, Progress, ServiceSpec, ServiceState},
    ipc::{self as channel, Address},
    join::{self, JoinCode},
    paths,
};
use spawn_proto::{
    ipc::{AgentToWindow, ClientKind, IPC_VER, LinkState, WindowToAgent},
    read_frame, write_frame,
};

use crate::{config, controls, host};

#[cfg(windows)]
const UNINSTALL_KEY: &str = "SpawnAgent";
/// The public key fingerprint the agent writes next to its key.
pub const FINGERPRINT_FILE: &str = "node.fingerprint";
/// The Start menu entry that shows the connect code in a terminal, where
/// there is no Spawn window (setup files from before it).
pub const CODE_SHORTCUT: &str = "Spawn - My connect code";
/// The Spawn window's Start menu entry, and its icon's entry among the
/// programs that start at sign-in.
pub const WINDOW_NAME: &str = "Spawn";
/// How long setup waits for the machine to enrol…
const ENROL_WAIT: Duration = Duration::from_secs(40);
/// …and for its code, once it has enrolled.
const CODE_WAIT: Duration = Duration::from_secs(10);

/// What a setup file sets the computer up for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Purpose {
    /// Join the control machine that made the file.
    Join(JoinCode),
    /// Be reachable by code (the public client setup file).
    Client,
}

/// Whether this program is a setup file.
#[must_use]
pub fn is_setup_file() -> bool {
    Bundle::read_own().is_ok_and(|bundle| purpose(&bundle).is_some())
}

/// A join code wins; one that cannot be read never turns the file into a
/// client setup file.
fn purpose(bundle: &Bundle) -> Option<Purpose> {
    if let Some(code) = bundle.get(join::BUNDLE_ENTRY) {
        let code = JoinCode::decode(std::str::from_utf8(code).ok()?).ok()?;
        return Some(Purpose::Join(code));
    }
    bundle.get(join::CLIENT_ENTRY).map(|_| Purpose::Client)
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// Installs (or updates) the agent from this setup file. Needs
/// administrator rights.
///
/// # Errors
/// A message for the person running setup.
pub fn install(_invoker: &Invoker, progress: &mut Progress) -> Result<(), String> {
    install_over(progress).inspect_err(|_| {
        // Nobody may be at the computer: a failed update must not leave it
        // out of reach.
        if spawn_core::update::updating() {
            let _ = install::start_service(paths::AGENT_SERVICE);
        }
    })
}

fn install_over(progress: &mut Progress) -> Result<(), String> {
    let bundle = Bundle::read_own().map_err(|err| err.to_string())?;
    let purpose = purpose(&bundle).ok_or_else(|| {
        "this file is not a setup file, or it is damaged. Download the Spawn client \
         again, or ask your support person for a new setup file."
            .to_owned()
    })?;
    progress.say(format!(
        "Installing Spawn Agent {}…",
        env!("CARGO_PKG_VERSION")
    ));
    let fail = |err: install::InstallError| err.to_string();

    install::stop_service(paths::AGENT_SERVICE).map_err(fail)?;
    let program = paths::agent_exe();
    install::install_file(&bundle.exe, &program, true).map_err(fail)?;
    progress.say(format!("  program        {}", program.display()));

    let data = paths::agent_data_dir();
    install::protect_dir(&data).map_err(fail)?;
    let config_file = paths::agent_config_file();
    if let Some(dir) = config_file.parent() {
        fs::create_dir_all(dir).map_err(|err| format!("creating {}: {err}", dir.display()))?;
    }
    let key_file = config::default_key_file();
    let node_id_file = host::node_id_file(&key_file);
    let already = match &purpose {
        Purpose::Join(code) => {
            let already = join_control(code, &config_file, &key_file)?;
            progress.say(format!("  settings       {}", config_file.display()));
            progress.say(format!("  control        {}", code.fingerprint()));
            already
        }
        Purpose::Client => {
            keep_or_write_client_settings(&config_file)?;
            progress.say(format!("  settings       {}", config_file.display()));
            None
        }
    };
    // Written afresh by the agent, so a code shown below is this key's.
    let code_file = paths::connect_code_file();
    let _ = fs::remove_file(&code_file);

    install::install_service(&ServiceSpec {
        name: paths::AGENT_SERVICE.to_owned(),
        display_name: "Spawn Agent".to_owned(),
        description: "Spawn agent: keeps this machine connected to its Spawn control \
                      machine so it can be managed."
            .to_owned(),
        exe: program.clone(),
        args: vec!["service".to_owned()],
    })
    .map_err(fail)?;
    install::start_service(paths::AGENT_SERVICE).map_err(fail)?;
    #[cfg(windows)]
    if let Err(err) = install::register_uninstall(&install::UninstallEntry {
        key: UNINSTALL_KEY.to_owned(),
        display_name: "Spawn Agent".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        exe: program,
        uninstall_args: "uninstall --pause".to_owned(),
    }) {
        progress.say(format!(
            "  warning        not added to Apps & Features ({err}); remove with \
             `spawn-agent uninstall`"
        ));
    }
    progress.say(format!(
        "  service        {} (starts with the computer)",
        paths::AGENT_SERVICE
    ));

    let window = install_window(&bundle, progress);

    if purpose == Purpose::Client {
        progress.say("\nGetting this computer's code…");
        let code = wait_for_code(&code_file)?;
        progress.say("\nSpawn is installed.");
        progress.say(client_message(code.as_deref(), window));
        return Ok(());
    }
    progress.say("\nConnecting to your support team…");
    let started = Instant::now();
    let (id, code) = loop {
        let id = read_trimmed(&node_id_file);
        let code = read_code(&code_file);
        // The agent writes the code as soon as it starts, so once the
        // machine has enrolled there is little left to wait for.
        let limit = if id.is_some() { CODE_WAIT } else { ENROL_WAIT };
        if (id.is_some() && code.is_some()) || started.elapsed() >= limit || refused() {
            break (id, code);
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let outcome = match (&id, &already) {
        (Some(_), Some(_)) => Outcome::Updated,
        (Some(_), None) => Outcome::Ready,
        (None, _) if refused() => {
            return Err(
                "the control machine refused this setup file (expired, used up, or this \
                 machine was removed). Ask your support person for a new setup file."
                    .into(),
            );
        }
        (None, _) => Outcome::NotReached,
    };
    progress.say(format!(
        "\nSpawn Agent is installed.\n  machine        {}\n  fingerprint    {}",
        id.as_deref().unwrap_or("(not enrolled yet)"),
        read_trimmed(&data.join(FINGERPRINT_FILE)).unwrap_or_else(|| "(not known yet)".into()),
    ));
    progress.say(closing_message(outcome, code.as_deref(), window));
    Ok(())
}

/// Writes the settings for joining `code`'s control machine; returns this
/// computer's id there if it has one already.
fn join_control(
    code: &JoinCode,
    config_file: &Path,
    key_file: &Path,
) -> Result<Option<String>, String> {
    let node_id_file = host::node_id_file(key_file);
    // Joining a different control machine starts a fresh enrolment.
    let previous = Conf::load(config_file)
        .ok()
        .flatten()
        .and_then(|conf| conf.get("orchestrator_key").map(str::to_owned));
    let control_key = code.key.to_hex();
    if previous.as_deref() != Some(control_key.as_str()) {
        let _ = fs::remove_file(&node_id_file);
    }
    fs::write(
        config_file,
        Conf::render(
            "Spawn Agent settings, written by the node setup.\n\
             orchestrator_key: the control machine's public key (what is dialled and pinned).\n\
             relay: default (public relays), disabled, or a relay URL.\n\
             orchestrator: optional direct address hints.",
            &[
                ("orchestrator_key", &control_key),
                ("relay", code.relay.as_deref().unwrap_or("default")),
                ("orchestrator", &code.addresses.join(", ")),
            ],
        ),
    )
    .map_err(|err| format!("writing {}: {err}", config_file.display()))?;

    let token_file = config::enroll_token_file(key_file);
    let already = read_trimmed(&node_id_file);
    if already.is_none() {
        fs::write(&token_file, &code.token)
            .map_err(|err| format!("writing the enrolment token: {err}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&token_file, fs::Permissions::from_mode(0o600));
        }
    } else {
        let _ = fs::remove_file(&token_file);
    }
    // Running this control machine's setup file lets it in again, also if
    // the person had ended its access.
    controls::Store::beside(key_file)
        .set_home_off(false)
        .map_err(|err| format!("writing the access settings: {err}"))?;
    Ok(already)
}

/// The settings of a computer that joins nobody. Ones that are there stay:
/// the public file is also how a computer is updated, and must not cut off
/// the control machine it was set up for.
fn keep_or_write_client_settings(config_file: &Path) -> Result<(), String> {
    match Conf::load(config_file) {
        Ok(Some(_)) => return Ok(()),
        Ok(None) => {}
        Err(err) => return Err(err.to_string()),
    }
    fs::write(
        config_file,
        Conf::render(
            "Spawn Agent settings, written by the client setup.\n\
             relay: default (public relays), disabled, or a relay URL.",
            &[("relay", "default")],
        ),
    )
    .map_err(|err| format!("writing {}: {err}", config_file.display()))
}

/// Installs the Spawn window if this setup file carries it; returns whether
/// this computer has one. Without it, a Start menu entry shows the code in
/// a terminal.
fn install_window(bundle: &Bundle, progress: &mut Progress) -> bool {
    let exe = paths::agent_window_exe();
    let installed = match bundle.get(join::WINDOW_ENTRY) {
        Some(window) if cfg!(windows) => match add_window(window, &exe) {
            Ok(()) => {
                progress.say(format!("  window         {}", exe.display()));
                true
            }
            Err(err) => {
                progress.say(format!("  warning        no Spawn window ({err})"));
                false
            }
        },
        // A setup file from before the window leaves an installed one alone.
        _ => cfg!(windows) && exe.exists(),
    };
    if installed {
        install::remove_start_menu_shortcut(CODE_SHORTCUT);
    } else if let Err(err) = install::add_start_menu_shortcut(
        CODE_SHORTCUT,
        &paths::agent_exe(),
        "code --pause",
        "Shows the code your support person needs to connect to this computer",
    ) {
        progress.say(format!("  warning        no Start menu shortcut ({err})"));
    }
    installed
}

#[cfg(windows)]
fn add_window(program: &[u8], exe: &Path) -> Result<(), String> {
    let fail = |err: install::InstallError| err.to_string();
    // Running copies end first: left running, an old icon stays beside the
    // new one, as two icons. Whoever runs setup starts the new ones (the
    // setup window, for the person who ran it); everyone else signed in
    // gets theirs at their next sign-in.
    // An update leaves them running: they start again by themselves when the
    // new agent tells them its version, as the person they belong to.
    if !spawn_core::update::updating() {
        install::end_program(exe);
    }
    install::install_file(program, exe, true).map_err(fail)?;
    install::add_autostart(WINDOW_NAME, exe, "--background").map_err(fail)?;
    install::add_start_menu_shortcut(
        WINDOW_NAME,
        exe,
        "",
        "Shows your code, and who can connect to this computer",
    )
    .map_err(fail)
}

#[cfg(not(windows))]
fn add_window(_program: &[u8], _exe: &Path) -> Result<(), String> {
    Err("the Spawn window is for Windows".into())
}

/// Whether the control machine has refused this computer: the agent says
/// so, or stopped because nobody else can connect either.
fn refused() -> bool {
    install::service_state(paths::AGENT_SERVICE) == ServiceState::Stopped
        || home_link(&Address::installed()) == Some(LinkState::Removed)
}

/// The state of the link to the control machine that made the setup file,
/// as the agent at `address` tells it.
fn home_link(address: &Address) -> Option<LinkState> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut stream = channel::connect(address).await.ok()?;
            let hello = WindowToAgent::Hello {
                ipc_ver: IPC_VER,
                kind: ClientKind::Console,
            };
            write_frame(&mut stream, &hello).await.ok()?;
            match read_frame::<_, AgentToWindow>(&mut stream).await.ok()?? {
                AgentToWindow::State(state) => state
                    .controls
                    .iter()
                    .find(|control| control.home)
                    .map(|control| control.link),
                _ => None,
            }
        })
        .await
        .ok()
        .flatten()
    })
}

/// How setup went, for the person at the computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// Enrolled just now: support can find it by its code.
    Ready,
    /// It had enrolled before (approved or not); the program was updated.
    Updated,
    /// The control machine has not answered yet.
    NotReached,
}

/// The last thing setup says: the code, big and alone, and what to do with
/// it. No technical words: whoever ran the setup file reads this.
fn closing_message(outcome: Outcome, code: Option<&str>, window: bool) -> String {
    let before = match outcome {
        Outcome::Ready => "This computer is ready.",
        Outcome::Updated => "This computer was already set up, and is now up to date.",
        Outcome::NotReached => {
            "This computer could not reach your support team yet. Check that it is\n\
             connected to the internet. It keeps trying by itself, also after you\n\
             close this window."
        }
    };
    let Some(code) = code else {
        return format!(
            "\n{before}\n\nYour code is not ready yet. In a minute, {}.",
            see_code_again(window)
        );
    };
    let after = match outcome {
        Outcome::Ready => {
            "Read this code to your support person.\n\
             They type it in and are connected to this computer."
        }
        Outcome::Updated => {
            "If your support person asks for your code, read it to them.\n\
             They type it in and are connected to this computer."
        }
        Outcome::NotReached => {
            "Read this code to your support person. They type it in and are\n\
             connected, as soon as this computer has reached them."
        }
    };
    format!(
        "\n{before}\n\n{}\n\n{after}\n\nTo see the code again, {}.",
        code_box(code),
        see_code_again(window)
    )
}

/// The code of a computer that joins nobody, once the service has made it.
fn wait_for_code(code_file: &Path) -> Result<Option<String>, String> {
    let started = Instant::now();
    loop {
        let code = read_code(code_file);
        if code.is_some() || started.elapsed() >= CODE_WAIT {
            return Ok(code);
        }
        if install::service_state(paths::AGENT_SERVICE) == ServiceState::Stopped {
            return Err("Spawn could not start on this computer. Restart it and try again.".into());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// The last thing the client setup says. Without a window, someone has to
/// be able to accept in a terminal.
fn client_message(code: Option<&str>, window: bool) -> String {
    let Some(code) = code else {
        return format!(
            "\nYour code is not ready yet. In a minute, {}.",
            see_code_again(window)
        );
    };
    let accept = if window {
        "Read this code to the person who will help you. Spawn asks you before\n\
         they get in."
    } else if cfg!(windows) {
        "To let someone in, open a terminal as administrator, run\n\
         `spawn-agent accept`, and read them this code."
    } else {
        "To let someone in, run `sudo spawn-agent accept` and read them this code.\n\
         It asks you before they get in. `sudo spawn-agent end-access` ends all access."
    };
    format!(
        "\n{}\n\n{accept}\n\nTo see the code again, {}.",
        code_box(code),
        see_code_again(window)
    )
}

fn see_code_again(window: bool) -> String {
    if window {
        format!("open {WINDOW_NAME} from the Start menu")
    } else if cfg!(windows) {
        format!("open \"{CODE_SHORTCUT}\" in the Start menu")
    } else {
        "run `spawn-agent code`".to_owned()
    }
}

fn code_box(code: &str) -> String {
    let line = "=".repeat(35);
    format!("  {line}\n\n     Your code:   {code}\n\n  {line}")
}

/// The connect code in `path`, if it holds one (`813 542 116`).
#[must_use]
pub fn read_code(path: &Path) -> Option<String> {
    let code = read_trimmed(path)?;
    let groups: Vec<&str> = code.split(' ').collect();
    (groups.len() == 3
        && groups
            .iter()
            .all(|group| group.len() == 3 && group.bytes().all(|b| b.is_ascii_digit())))
    .then_some(code)
}

/// Writes the connect code where everyone on this computer can read it.
///
/// # Errors
/// If the file cannot be written.
pub fn write_code(path: &Path, code: &str) -> std::io::Result<()> {
    fs::write(path, format!("{code}\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o644))?;
    }
    Ok(())
}

/// What `spawn-agent code` shows, and whether there is a code to show.
#[must_use]
pub fn code_text() -> (String, bool) {
    describe_code(
        read_code(&paths::connect_code_file()).as_deref(),
        install::service_state(paths::AGENT_SERVICE),
    )
}

fn describe_code(code: Option<&str>, service: ServiceState) -> (String, bool) {
    match (code, service) {
        (_, ServiceState::Missing) => (
            "This computer has no code yet. Run the Spawn setup file, and it will show\n\
             you the code."
                .to_owned(),
            false,
        ),
        (None, _) => (
            "The code is not ready yet. Wait a minute and try again. If it still does\n\
             not appear, restart the computer."
                .to_owned(),
            false,
        ),
        (Some(code), ServiceState::Stopped) => (
            format!(
                "{}\n\nSpawn is not running on this computer, so nobody can connect to it.\n\
                 Restart the computer. If this message comes back, ask your support\n\
                 person for a new setup file.",
                code_box(code)
            ),
            true,
        ),
        (Some(code), _) => (
            format!(
                "{}\n\nRead this code to your support person.\n\
                 They type it in and are connected to this computer.",
                code_box(code)
            ),
            true,
        ),
    }
}

/// Removes the agent. Keeps its key and enrolment unless `purge`.
///
/// # Errors
/// A message for the person running setup.
pub fn uninstall(_invoker: &Invoker, progress: &mut Progress, purge: bool) -> Result<(), String> {
    progress.say("Removing Spawn Agent…");
    install::remove_service(paths::AGENT_SERVICE).map_err(|err| err.to_string())?;
    #[cfg(windows)]
    install::unregister_uninstall(UNINSTALL_KEY);
    install::remove_start_menu_shortcut(CODE_SHORTCUT);
    install::remove_start_menu_shortcut(WINDOW_NAME);
    #[cfg(windows)]
    {
        install::remove_autostart(WINDOW_NAME);
        // Running copies would keep the program folder from being deleted.
        install::end_program(&paths::agent_window_exe());
    }
    let _ = fs::remove_file(paths::connect_code_file());
    let data = paths::agent_data_dir();
    if purge {
        let _ = fs::remove_dir_all(&data);
        let config_file = paths::agent_config_file();
        let _ = fs::remove_file(&config_file);
        // Spawn's own folders that are now empty (on Windows the parent of
        // the data, on Linux also /etc/spawn); kept while the control
        // service's data is in them.
        for dir in [data.parent(), config_file.parent()].into_iter().flatten() {
            install::remove_spawn_dir_if_empty(dir);
        }
        progress.say(format!("  removed key and settings in {}", data.display()));
    } else {
        progress.say(format!(
            "  kept key and enrolment in {} (reinstalling reuses them)",
            data.display()
        ));
    }
    if cfg!(windows) {
        install::remove_dir_later(&paths::agent_install_dir());
    } else {
        let _ = fs::remove_file(paths::agent_exe());
    }
    progress.say("Spawn Agent has been removed.");
    Ok(())
}

/// A detail kept in the agent's data directory, which only administrators
/// may read.
fn detail(path: &Path, missing: &str) -> String {
    match fs::read_to_string(path) {
        Ok(text) if !text.trim().is_empty() => text.trim().to_owned(),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            "(only administrators can see this)".to_owned()
        }
        _ => missing.to_owned(),
    }
}

/// A short status report for people: the connect code first, then the
/// details a support person may ask for.
#[must_use]
pub fn status() -> String {
    let state = match install::service_state(paths::AGENT_SERVICE) {
        ServiceState::Missing => "not installed",
        ServiceState::Running => "running",
        ServiceState::Stopped => "stopped",
        ServiceState::Changing => "starting or stopping",
    };
    let data = paths::agent_data_dir();
    let node = detail(&data.join("node.id"), "not enrolled");
    let fingerprint = detail(&data.join(FINGERPRINT_FILE), "-");
    let (code, _) = code_text();
    format!(
        "{code}\n\nSpawn Agent {}\n  service        {state}\n  node           {node}\n  fingerprint    {fingerprint}\n  settings       {}",
        env!("CARGO_PKG_VERSION"),
        paths::agent_config_file().display(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "813 542 116";

    #[test]
    fn setup_ends_with_the_code_in_every_outcome() {
        for outcome in [Outcome::Ready, Outcome::Updated, Outcome::NotReached] {
            let text = closing_message(outcome, Some(CODE), false);
            assert!(text.contains(CODE), "{outcome:?}");
            assert!(text.contains("support person"), "{outcome:?}");
            for word in ["node", "enrol", "fingerprint", "control machine", "approve"] {
                assert!(!text.contains(word), "{outcome:?} says {word:?}:\n{text}");
            }
        }
        assert!(closing_message(Outcome::NotReached, Some(CODE), false).contains("internet"));
        assert!(closing_message(Outcome::Updated, Some(CODE), false).contains("already set up"));
        let waiting = closing_message(Outcome::Ready, None, false);
        assert!(waiting.contains("not ready yet") && waiting.contains(&see_code_again(false)));
        // With the window, that is where the code is.
        let windowed = closing_message(Outcome::Ready, Some(CODE), true);
        assert!(
            windowed.contains("open Spawn from the Start menu"),
            "{windowed}"
        );
        assert!(!windowed.contains(CODE_SHORTCUT));
    }

    #[test]
    fn a_setup_file_is_for_a_control_machine_or_for_everyone() {
        let join = JoinCode {
            key: spawn_proto::PublicKeyBytes::from([7; 32]),
            relay: None,
            addresses: Vec::new(),
            token: "se_test".into(),
        };
        let text = join.encode();
        let bundle = |entries: &[(&str, &[u8])]| {
            purpose(&Bundle::parse(&Bundle::assemble(b"agent", entries)).unwrap())
        };
        let (code, client) = (
            (join::BUNDLE_ENTRY, text.as_bytes()),
            (join::CLIENT_ENTRY, &b""[..]),
        );
        assert_eq!(bundle(&[client]), Some(Purpose::Client));
        assert_eq!(bundle(&[code]), Some(Purpose::Join(join.clone())));
        assert_eq!(bundle(&[client, code]), Some(Purpose::Join(join)));
        assert_eq!(bundle(&[client, (join::BUNDLE_ENTRY, b"damaged")]), None);
        assert_eq!(bundle(&[(join::WINDOW_ENTRY, b"window")]), None);
    }

    /// Updating with the public file must not cut off a control machine.
    #[test]
    fn the_client_setup_keeps_settings_that_are_there() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agent.conf");
        keep_or_write_client_settings(&file).unwrap();
        let fresh = Conf::load(&file).unwrap().unwrap();
        assert_eq!(fresh.get("relay"), Some("default"));
        assert_eq!(fresh.get("orchestrator_key"), None);

        let theirs = "orchestrator_key = ab\nrelay = disabled\n";
        fs::write(&file, theirs).unwrap();
        keep_or_write_client_settings(&file).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), theirs);
    }

    #[test]
    fn the_client_setup_ends_with_the_code_and_who_decides() {
        for window in [true, false] {
            let text = client_message(Some(CODE), window);
            assert!(text.contains(CODE) && text.contains(&see_code_again(window)));
            assert_eq!(text.contains("spawn-agent accept"), !window, "{text}");
        }
        assert!(client_message(None, true).contains("not ready yet"));
    }

    #[test]
    fn setup_reads_the_link_from_the_agent() {
        // Nothing listens there.
        assert_eq!(home_link(&Address::custom("spawn-setup-test-nobody")), None);
    }

    #[test]
    fn the_code_screen_says_what_to_do() {
        let (text, found) = describe_code(Some(CODE), ServiceState::Running);
        assert!(found && text.contains(CODE) && text.contains("support person"));
        let (text, found) = describe_code(Some(CODE), ServiceState::Stopped);
        assert!(found && text.contains("not running"));
        let (text, found) = describe_code(None, ServiceState::Running);
        assert!(!found && text.contains("Wait a minute"));
        // A code left behind by a removed agent connects nobody.
        let (text, found) = describe_code(Some(CODE), ServiceState::Missing);
        assert!(!found && !text.contains(CODE) && text.contains("setup file"));
    }

    #[test]
    fn code_files_hold_a_code_or_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("connect-code.txt");
        assert_eq!(read_code(&path), None);
        write_code(&path, CODE).unwrap();
        assert_eq!(read_code(&path).as_deref(), Some(CODE));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o644, "everyone reads, only the owner writes");
        }
        for damaged in ["", "813 542", "813 542 11x", "813542116", "813 542 116 1"] {
            fs::write(&path, damaged).unwrap();
            assert_eq!(read_code(&path), None, "{damaged:?}");
        }
    }
}
