//! Where installed Spawn programs keep their files.
//!
//! | | Windows | Linux / macOS |
//! |---|---|---|
//! | Control program | `C:\Program Files\Spawn\spawn.exe` | `/usr/local/bin/spawn` |
//! | Control data (key, database, logs) | `C:\ProgramData\Spawn\control` | `/var/lib/spawn/control` |
//! | Agent program | `C:\Program Files\Spawn Agent\spawn-agent.exe` | `/usr/local/bin/spawn-agent` |
//! | Agent configuration | `C:\ProgramData\Spawn\node\agent.conf` | `/etc/spawn/agent.conf` |
//! | Agent connect code (readable by everyone) | `C:\Program Files\Spawn Agent\connect-code.txt` | `/etc/spawn/connect-code` |
//! | Agent data (key, node id) | `C:\ProgramData\Spawn\node` | `/var/lib/spawn/node` |
//! | Files that support and the person there share | `C:\Users\Public\Spawn Files` | `/srv/spawn-files` |
//! | CLI settings (per user) | `%APPDATA%\Spawn\client.conf` | `~/.config/spawn/client.conf` |

use std::path::PathBuf;

/// Windows service / systemd unit name of the control service.
pub const CONTROL_SERVICE: &str = if cfg!(windows) { "Spawn" } else { "spawn" };
/// Windows service / systemd unit name of the agent.
pub const AGENT_SERVICE: &str = if cfg!(windows) {
    "SpawnAgent"
} else {
    "spawn-agent"
};

fn env_dir(name: &str, fallback: &str) -> PathBuf {
    std::env::var_os(name).map_or_else(|| PathBuf::from(fallback), PathBuf::from)
}

fn program_files() -> PathBuf {
    env_dir("ProgramFiles", r"C:\Program Files")
}

fn program_data() -> PathBuf {
    env_dir("ProgramData", r"C:\ProgramData").join("Spawn")
}

/// Directory the control program is installed into.
#[must_use]
pub fn control_install_dir() -> PathBuf {
    if cfg!(windows) {
        program_files().join("Spawn")
    } else {
        PathBuf::from("/usr/local/bin")
    }
}

/// The installed control program.
#[must_use]
pub fn control_exe() -> PathBuf {
    control_install_dir().join(if cfg!(windows) { "spawn.exe" } else { "spawn" })
}

/// Control service data: key, database, configuration, logs.
#[must_use]
pub fn control_data_dir() -> PathBuf {
    if cfg!(windows) {
        program_data().join("control")
    } else {
        PathBuf::from("/var/lib/spawn/control")
    }
}

/// Directory the agent is installed into.
#[must_use]
pub fn agent_install_dir() -> PathBuf {
    if cfg!(windows) {
        program_files().join("Spawn Agent")
    } else {
        PathBuf::from("/usr/local/bin")
    }
}

/// The installed agent.
#[must_use]
pub fn agent_exe() -> PathBuf {
    agent_install_dir().join(if cfg!(windows) {
        "spawn-agent.exe"
    } else {
        "spawn-agent"
    })
}

/// The Spawn window and icon (Windows), installed with the agent.
#[must_use]
pub fn agent_window_exe() -> PathBuf {
    agent_install_dir().join("spawn-window.exe")
}

/// The computer's connect code, for the person sitting at it: every user may
/// read it (the data directory is closed to them), only administrators can
/// change it. The code is not a secret (`identity::connect_code`).
#[must_use]
pub fn connect_code_file() -> PathBuf {
    if cfg!(windows) {
        agent_install_dir().join("connect-code.txt")
    } else {
        PathBuf::from("/etc/spawn/connect-code")
    }
}

/// Agent data: key, node id, pending enrolment token, logs.
#[must_use]
pub fn agent_data_dir() -> PathBuf {
    if cfg!(windows) {
        program_data().join("node")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/Spawn")
    } else {
        PathBuf::from("/var/lib/spawn/node")
    }
}

/// The folder for files that go between support and the person at this
/// computer. Everybody who can sign in to the computer can read it.
#[must_use]
pub fn shared_files_dir() -> PathBuf {
    if cfg!(windows) {
        env_dir("PUBLIC", r"C:\Users\Public").join("Spawn Files")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Users/Shared/Spawn Files")
    } else {
        PathBuf::from("/srv/spawn-files")
    }
}

/// The agent's configuration file.
#[must_use]
pub fn agent_config_file() -> PathBuf {
    if cfg!(windows) || cfg!(target_os = "macos") {
        agent_data_dir().join("agent.conf")
    } else {
        PathBuf::from("/etc/spawn/agent.conf")
    }
}

/// The current user's CLI settings file.
#[must_use]
pub fn client_config_file() -> PathBuf {
    client_config_dir().join("client.conf")
}

/// Name of the CLI settings Claude Code uses, next to `client.conf`: the
/// same control machine, with Claude's own token (written by setup).
pub const CLAUDE_CONF: &str = "claude.conf";

/// The current user's Spawn settings directory.
#[must_use]
pub fn client_config_dir() -> PathBuf {
    if cfg!(windows) {
        env_dir("APPDATA", r"C:\Users\Default\AppData\Roaming").join("Spawn")
    } else if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(xdg).join("spawn")
    } else {
        env_dir("HOME", "/root").join(".config").join("spawn")
    }
}
