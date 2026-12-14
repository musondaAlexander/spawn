//! A node setup file installs the agent: run it (double-click on Windows,
//! `sudo` on Linux) and it does everything below. HUMAN-EYES PATH: it
//! changes system settings and handles an enrolment token.
//!
//! 1. Reads the join code appended to this file (the control machine's key,
//!    relay and address hints, enrolment token).
//! 2. Copies the agent *without* the join code to Program Files
//!    (`/usr/local/bin`), so the token never stays in the installed program.
//! 3. Writes `agent.conf`, and the token to `enroll.token` in the data
//!    directory (readable only by the system and administrators / root),
//!    unless the node is already enrolled with the same control machine.
//! 4. Registers and starts the agent service; the service enrols, deletes
//!    the token file, and connects once an admin approves the node.
//! 5. Waits briefly to report the outcome and the key fingerprint.

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use spawn_core::{
    bundle::Bundle,
    conf::Conf,
    install::{self, Invoker, Progress, ServiceSpec, ServiceState},
    join::{self, JoinCode},
    paths,
};

use crate::{config, host};

#[cfg(windows)]
const UNINSTALL_KEY: &str = "SpawnAgent";
/// The public key fingerprint the agent writes next to its key.
pub const FINGERPRINT_FILE: &str = "node.fingerprint";

/// The join code appended to this program, if it is a node setup file.
#[must_use]
pub fn own_join_code() -> Option<(Bundle, JoinCode)> {
    let bundle = Bundle::read_own().ok()?;
    let text = std::str::from_utf8(bundle.get(join::BUNDLE_ENTRY)?).ok()?;
    let code = JoinCode::decode(text).ok()?;
    Some((bundle, code))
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
    let (bundle, code) = own_join_code().ok_or_else(|| {
        "this file is not a node setup file. On the control machine, run \
         `spawn node-installer` and use the file it makes."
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

    // Joining a different control machine starts a fresh enrolment.
    let previous = Conf::load(&config_file)
        .ok()
        .flatten()
        .and_then(|conf| conf.get("orchestrator_key").map(str::to_owned));
    let control_key = code.key.to_hex();
    if previous.as_deref() != Some(control_key.as_str()) {
        let _ = fs::remove_file(&node_id_file);
    }
    fs::write(
        &config_file,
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

    let token_file = config::enroll_token_file(&key_file);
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
    progress.say(format!("  settings       {}", config_file.display()));
    progress.say(format!("  control        {}", code.fingerprint()));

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

    progress.say("\nConnecting to the control machine…");
    let deadline = Instant::now() + Duration::from_secs(40);
    let fingerprint_file = data.join(FINGERPRINT_FILE);
    let outcome = loop {
        if let Some(id) = read_trimmed(&node_id_file) {
            break Some(id);
        }
        if Instant::now() >= deadline
            || install::service_state(paths::AGENT_SERVICE) == ServiceState::Stopped
        {
            break None;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let fingerprint = read_trimmed(&fingerprint_file).unwrap_or_else(|| "(not known yet)".into());
    match (outcome, already) {
        (Some(id), Some(_)) => progress.say(format!(
            "This machine is already enrolled as {id}; the agent was updated."
        )),
        (Some(id), None) => progress.say(format!(
            "Enrolled as {id}.\n\n\
             Ask your administrator to approve this machine. They will see it in\n\
             `spawn node pending` and should check this fingerprint:\n  {fingerprint}"
        )),
        (None, _) if install::service_state(paths::AGENT_SERVICE) == ServiceState::Stopped => {
            return Err(
                "the control machine refused this setup file (expired, used up, or this \
                 machine was removed). Ask for a new node setup file."
                    .into(),
            );
        }
        (None, _) => progress.say(format!(
            "The control machine has not answered yet. The agent keeps trying in the\n\
             background and enrols as soon as it can reach it (check that the control\n\
             machine is on and has internet access).\n\
             This machine's fingerprint: {fingerprint}"
        )),
    }
    progress.say("\nSpawn Agent is installed.");
    Ok(())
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

/// A short status report for people.
#[must_use]
pub fn status() -> String {
    let state = match install::service_state(paths::AGENT_SERVICE) {
        ServiceState::Missing => "not installed",
        ServiceState::Running => "running",
        ServiceState::Stopped => "stopped",
        ServiceState::Changing => "starting or stopping",
    };
    let data = paths::agent_data_dir();
    let node = read_trimmed(&data.join("node.id")).unwrap_or_else(|| "not enrolled".into());
    let fingerprint = read_trimmed(&data.join(FINGERPRINT_FILE)).unwrap_or_else(|| "-".into());
    format!(
        "Spawn Agent {}\n  service        {state}\n  node           {node}\n  fingerprint    {fingerprint}\n  settings       {}",
        env!("CARGO_PKG_VERSION"),
        paths::agent_config_file().display(),
    )
}
