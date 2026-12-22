//! Linux (and other Unix): systemd units, root, file modes. The firewall
//! and PATH need no changes (`/usr/local/bin` is on PATH, and nodes only
//! dial out).

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use super::{InstallError, Invoker, Result, ServiceSpec, ServiceState, io_error, run, safe_url};

pub(crate) fn set_executable(path: &Path, executable: bool) -> std::io::Result<()> {
    let mode = if executable { 0o755 } else { 0o644 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// Whether this process runs as root.
#[must_use]
pub fn is_elevated() -> bool {
    run("checking the user", Command::new("id").arg("-u")).is_ok_and(|uid| uid.trim() == "0")
}

fn home_of(user: &str) -> Option<PathBuf> {
    let entry = run(
        "looking up the user",
        Command::new("getent").args(["passwd", user]),
    )
    .ok()?;
    entry
        .trim()
        .split(':')
        .nth(5)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// The person running setup: with sudo, the user who ran sudo.
///
/// # Errors
/// Never in practice; kept for parity with Windows.
pub fn current_invoker() -> Result<Invoker> {
    let sudo_user = std::env::var("SUDO_USER").ok().filter(|u| u != "root");
    let ids = sudo_user.as_ref().and_then(|_| {
        let uid = std::env::var("SUDO_UID").ok()?.parse().ok()?;
        let gid = std::env::var("SUDO_GID").ok()?.parse().ok()?;
        Some((uid, gid))
    });
    let user = sudo_user
        .clone()
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_else(|| "root".to_owned());
    let home = sudo_user
        .as_deref()
        .and_then(home_of)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/root"));
    Ok(Invoker {
        user,
        sid: None,
        ids,
        config_dir: home.join(".config").join("spawn"),
        desktop: home.clone(),
        home,
    })
}

/// Linux setups must already run as root.
///
/// # Errors
/// Always [`InstallError::NotElevated`].
pub fn run_elevated(
    _args: &[&str],
    _invoker: &Invoker,
    _show: &mut dyn FnMut(&str),
) -> Result<i32> {
    Err(InstallError::NotElevated)
}

/// Creates `path` readable only by root (0700).
///
/// # Errors
/// I/O errors.
pub fn protect_dir(path: &Path) -> Result<()> {
    let what = format!("restricting access to {}", path.display());
    fs::create_dir_all(path).map_err(io_error(what.clone()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(io_error(what))
}

/// Gives `path` to the user who ran sudo, readable only by them.
pub(crate) fn give_to_user(invoker: &Invoker, path: &Path, is_dir: bool) -> Result<()> {
    let what = format!("restricting access to {}", path.display());
    if let Some((uid, gid)) = invoker.ids {
        std::os::unix::fs::chown(path, Some(uid), Some(gid)).map_err(io_error(what.clone()))?;
    }
    let mode = if is_dir { 0o700 } else { 0o600 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(io_error(what))
}

fn has_systemd() -> bool {
    Path::new("/run/systemd/system").is_dir()
}

fn unit_path(name: &str) -> PathBuf {
    PathBuf::from(format!("/etc/systemd/system/{name}.service"))
}

fn systemctl(what: &str, args: &[&str]) -> Result<()> {
    run(what, Command::new("systemctl").args(args)).map(|_| ())
}

/// Writes a systemd unit (restart on failure, but not after exit codes 3
/// and 4: revoked, or enrolment refused) and enables it.
///
/// # Errors
/// [`InstallError::NoServiceManager`] without systemd, or I/O errors.
pub fn install_service(spec: &ServiceSpec) -> Result<()> {
    let command = std::iter::once(spec.exe.display().to_string())
        .chain(spec.args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    if !has_systemd() {
        return Err(InstallError::NoServiceManager { command });
    }
    let unit = format!(
        "[Unit]\n\
         Description={display} - {description}\n\
         After=network-online.target\n\
         Wants=network-online.target\n\n\
         [Service]\n\
         ExecStart={command}\n\
         Restart=on-failure\n\
         RestartSec=10\n\
         RestartPreventExitStatus=3 4\n\n\
         [Install]\n\
         WantedBy=multi-user.target\n",
        display = spec.display_name,
        description = spec.description,
    );
    let path = unit_path(&spec.name);
    fs::write(&path, unit).map_err(io_error(format!("writing {}", path.display())))?;
    systemctl("reloading systemd", &["daemon-reload"])?;
    systemctl("enabling the service", &["enable", &spec.name])
}

/// Starts (or restarts) the unit.
///
/// # Errors
/// If `systemctl` fails.
pub fn start_service(name: &str) -> Result<()> {
    systemctl("starting the service", &["restart", name])
}

/// Stops the unit; succeeds if it is not installed.
///
/// # Errors
/// If `systemctl` fails for an installed unit.
pub fn stop_service(name: &str) -> Result<()> {
    if !has_systemd() || !unit_path(name).exists() {
        return Ok(());
    }
    systemctl("stopping the service", &["stop", name])
}

/// Stops, disables and deletes the unit.
///
/// # Errors
/// I/O errors.
pub fn remove_service(name: &str) -> Result<()> {
    if !unit_path(name).exists() {
        return Ok(());
    }
    if has_systemd() {
        let _ = systemctl("stopping the service", &["disable", "--now", name]);
    }
    fs::remove_file(unit_path(name)).map_err(io_error("removing the systemd unit"))?;
    if has_systemd() {
        let _ = systemctl("reloading systemd", &["daemon-reload"]);
    }
    Ok(())
}

/// The unit's state.
#[must_use]
pub fn service_state(name: &str) -> ServiceState {
    if !unit_path(name).exists() {
        return ServiceState::Missing;
    }
    match run(
        "checking the service",
        Command::new("systemctl").args(["is-active", name]),
    ) {
        Ok(state) if state.trim() == "active" => ServiceState::Running,
        _ => ServiceState::Stopped,
    }
}

/// Not needed: nodes dial out, and the control service's port is opened by
/// the distribution's firewall tool if one is active.
///
/// # Errors
/// Never.
pub fn allow_inbound_udp(_rule: &str, _exe: &Path, _port: u16) -> Result<()> {
    Ok(())
}

/// Nothing to remove.
pub fn remove_firewall_rule(_rule: &str) {}

/// Nothing to do: programs install into `/usr/local/bin`.
///
/// # Errors
/// Never.
pub fn add_to_path(_dir: &Path) -> Result<()> {
    Ok(())
}

/// Nothing to do.
///
/// # Errors
/// Never.
pub fn remove_from_path(_dir: &Path) -> Result<()> {
    Ok(())
}

/// Nothing to do: there is no Start menu to add to.
///
/// # Errors
/// Never.
pub fn add_start_menu_shortcut(
    _name: &str,
    _exe: &Path,
    _args: &str,
    _description: &str,
) -> Result<()> {
    Ok(())
}

/// Nothing to remove.
pub fn remove_start_menu_shortcut(_name: &str) {}

/// Opens `url` in the default browser (`xdg-open`), without waiting for it.
///
/// # Errors
/// [`InstallError::UnsafeUrl`] for anything but `https://` and this
/// computer's own pages, or if `xdg-open` cannot start.
pub fn open_url(url: &str) -> Result<()> {
    Command::new("xdg-open")
        .arg(safe_url(url)?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(io_error("opening the browser"))
}

/// Removes `dir` now (a running program may delete its own file on Unix).
pub fn remove_dir_later(dir: &Path) {
    let _ = fs::remove_dir_all(dir);
}
