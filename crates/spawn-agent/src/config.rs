//! Agent configuration from command-line flags and environment variables.
//! (The installer writes a config file from S5.)

use std::{path::PathBuf, time::Duration};

use spawn_core::identity::Fingerprint;
use spawn_proto::NodeId;

/// Usage text for `--help` and configuration errors.
pub const USAGE: &str = "\
usage: spawn-agent [options]

  --orchestrator HOST:PORT          orchestrator QUIC address   [SPAWN_ORCHESTRATOR]
  --orchestrator-fingerprint FP     pinned key, SHA256:<hex>     [SPAWN_ORCHESTRATOR_FP]
  --key-file PATH                   node key file                [SPAWN_KEY_FILE]
  --node-id ID                      node id from enrolment       [SPAWN_NODE_ID]
  --print-fingerprint               create/load the key, print its fingerprint, exit
  --version | --help";

/// Agent settings.
#[derive(Debug, Clone)]
pub struct AgentConfig {
    /// Orchestrator address (`host:port`), resolved on every connection attempt.
    pub orchestrator: String,
    /// Pinned orchestrator key fingerprint.
    pub orchestrator_fingerprint: Fingerprint,
    /// Node key file.
    pub key_file: PathBuf,
    /// Node id (empty until enrolment exists, S3).
    pub node_id: NodeId,
    /// Heartbeat interval.
    pub heartbeat: Duration,
    /// Reconnect backoff floor.
    pub backoff_min: Duration,
    /// Reconnect backoff ceiling.
    pub backoff_max: Duration,
}

impl AgentConfig {
    /// Settings with the spec defaults (30 s heartbeat, 1 s → 60 s backoff).
    #[must_use]
    pub fn new(
        orchestrator: String,
        orchestrator_fingerprint: Fingerprint,
        key_file: PathBuf,
    ) -> Self {
        Self {
            orchestrator,
            orchestrator_fingerprint,
            key_file,
            node_id: NodeId::from(""),
            heartbeat: Duration::from_secs(30),
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
        }
    }
}

/// What the command line asked for.
#[derive(Debug)]
pub enum Command {
    /// Run the service.
    Run(AgentConfig),
    /// Print the node key fingerprint.
    PrintFingerprint(PathBuf),
    /// Print the version.
    Version,
    /// Print usage.
    Help,
}

/// Configuration errors (exit code 2).
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// A required setting is missing.
    #[error("missing {flag} (or {env})")]
    Missing {
        /// Flag name.
        flag: &'static str,
        /// Environment variable.
        env: &'static str,
    },
    /// A flag is unknown or lacks its value.
    #[error("bad argument: {0}")]
    BadArgument(String),
    /// The fingerprint is malformed.
    #[error("invalid --orchestrator-fingerprint (expected SHA256:<64 hex>)")]
    BadFingerprint,
}

/// Default key file location for the platform.
#[must_use]
pub fn default_key_file() -> PathBuf {
    if cfg!(windows) {
        std::env::var_os("ProgramData")
            .map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from)
            .join("Spawn")
            .join("node.key")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/Spawn/node.key")
    } else {
        PathBuf::from("/var/lib/spawn/node.key")
    }
}

/// Parses flags (excluding the program name), falling back to `env`.
///
/// # Errors
/// [`ConfigError`] for unknown flags, missing values or bad settings.
pub fn parse(
    args: impl IntoIterator<Item = String>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Command, ConfigError> {
    let mut orchestrator = env("SPAWN_ORCHESTRATOR");
    let mut fingerprint = env("SPAWN_ORCHESTRATOR_FP");
    let mut key_file = env("SPAWN_KEY_FILE").map(PathBuf::from);
    let mut node_id = env("SPAWN_NODE_ID");
    let mut print_fingerprint = false;

    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| ConfigError::BadArgument(format!("{name} needs a value")))
        };
        match arg.as_str() {
            "--orchestrator" => orchestrator = Some(value("--orchestrator")?),
            "--orchestrator-fingerprint" => {
                fingerprint = Some(value("--orchestrator-fingerprint")?);
            }
            "--key-file" => key_file = Some(PathBuf::from(value("--key-file")?)),
            "--node-id" => node_id = Some(value("--node-id")?),
            "--print-fingerprint" => print_fingerprint = true,
            "--version" | "-V" => return Ok(Command::Version),
            "--help" | "-h" => return Ok(Command::Help),
            other => return Err(ConfigError::BadArgument(other.to_owned())),
        }
    }

    let key_file = key_file.unwrap_or_else(default_key_file);
    if print_fingerprint {
        return Ok(Command::PrintFingerprint(key_file));
    }
    let orchestrator = orchestrator.ok_or(ConfigError::Missing {
        flag: "--orchestrator",
        env: "SPAWN_ORCHESTRATOR",
    })?;
    let fingerprint = fingerprint
        .ok_or(ConfigError::Missing {
            flag: "--orchestrator-fingerprint",
            env: "SPAWN_ORCHESTRATOR_FP",
        })?
        .parse()
        .map_err(|_| ConfigError::BadFingerprint)?;

    let mut config = AgentConfig::new(orchestrator, fingerprint, key_file);
    if let Some(id) = node_id {
        config.node_id = NodeId::from(id);
    }
    Ok(Command::Run(config))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    const FP: &str = "SHA256:abababababababababababababababababababababababababababababababab";

    #[test]
    fn flags_override_environment() {
        let cmd = parse(
            args(&["--orchestrator", "flag:4433", "--key-file", "k"]),
            |name| match name {
                "SPAWN_ORCHESTRATOR" => Some("env:4433".into()),
                "SPAWN_ORCHESTRATOR_FP" => Some(FP.into()),
                _ => None,
            },
        )
        .unwrap();
        let Command::Run(config) = cmd else {
            panic!("expected run")
        };
        assert_eq!(config.orchestrator, "flag:4433");
        assert_eq!(config.key_file, PathBuf::from("k"));
        assert_eq!(config.heartbeat, Duration::from_secs(30));
    }

    #[test]
    fn missing_and_bad_settings_are_reported() {
        assert!(matches!(
            parse(args(&[]), |_| None),
            Err(ConfigError::Missing { .. })
        ));
        assert!(matches!(
            parse(
                args(&[
                    "--orchestrator",
                    "x:1",
                    "--orchestrator-fingerprint",
                    "nope"
                ]),
                |_| None
            ),
            Err(ConfigError::BadFingerprint)
        ));
        assert!(matches!(
            parse(args(&["--bogus"]), |_| None),
            Err(ConfigError::BadArgument(_))
        ));
    }

    #[test]
    fn print_fingerprint_needs_no_orchestrator() {
        assert!(matches!(
            parse(args(&["--print-fingerprint"]), |_| None),
            Ok(Command::PrintFingerprint(_))
        ));
    }
}
