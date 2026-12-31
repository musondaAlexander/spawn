//! Agent configuration: command-line flags, environment variables, and the
//! `agent.conf` file the node setup writes (first match wins).

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use spawn_core::{
    codes::CodeDirectory,
    conf::Conf,
    ipc::Address,
    net::{self, Relays},
    paths,
    update::Source,
};
use spawn_proto::{EnrollToken, NodeId, PublicKeyBytes};

use crate::{host, updates::Updates};

/// Usage text for `--help` and configuration errors.
pub const USAGE: &str = "\
usage: spawn-agent                    install from a setup file (what double-click does)
       spawn-agent install            the same, explicitly (Linux: run with sudo)
       spawn-agent uninstall [--purge] remove the agent (--purge also deletes its key)
       spawn-agent code               show this computer's connect code
       spawn-agent accept             answer requests to connect in this terminal
                                      (run as administrator or with sudo)
       spawn-agent end-access [NUMBER] end everyone's access to this computer at once and
                                      stop what they are running, or only the access of
                                      the one with this number (Linux: run with sudo)
       spawn-agent join NUMBER        join the server with this number (run as
                                      administrator or with sudo)
       spawn-agent update             install the newest version of Spawn, if there is one
       spawn-agent help-me TEXT       ask whoever looks after this computer for help
       spawn-agent status             show whether the agent is installed and enrolled
       spawn-agent [options]          run in this window (for testing)

options:
  --config PATH                     settings file          [SPAWN_AGENT_CONFIG]
  --orchestrator-key HEX            control machine's public key (64 hex)
                                                           [SPAWN_ORCHESTRATOR_KEY]
  --orchestrator HOST:PORT[,…]      direct address hints (optional) [SPAWN_ORCHESTRATOR]
  --relay default|disabled|URL      relay servers (default: public) [SPAWN_RELAY]
  --key-file PATH                   node key file          [SPAWN_KEY_FILE]
  --enroll TOKEN                    one-time enrolment token [SPAWN_ENROLL_TOKEN]
                                    (ignored once the node has enrolled)
  --window NAME                     let a Spawn window connect on this channel, and
                                    let others ask for access by code
  --print-fingerprint               create/load the key, print its fingerprint, exit
  --version | --help

The node id is kept in node.id next to the key file.

exit codes: 0 stopped, 1 error, 2 bad configuration, 3 revoked,
            4 enrolment refused (bad, expired or used token)";

/// Agent settings.
#[derive(Debug, Clone)]
pub struct AgentConfig {
    /// The public key of the control machine this computer was set up for:
    /// what the agent dials, and the only key it accepts on the other end.
    /// `None` on a computer set up with the public client setup file, where
    /// only people who asked by code and were accepted have access.
    pub orchestrator_key: Option<PublicKeyBytes>,
    /// Direct address hints (`host:port`, comma-separated; may be empty),
    /// resolved on every connection attempt. iroh also finds the control
    /// machine through its relay.
    pub orchestrator: String,
    /// Relay servers.
    pub relays: Relays,
    /// Node key file.
    pub key_file: PathBuf,
    /// Node id from enrolment; empty until the node has enrolled.
    /// [`run`](crate::run) loads it from `node_id_file` when that is set.
    pub node_id: NodeId,
    /// Where the node id is persisted; `None` keeps it in memory only.
    pub node_id_file: Option<PathBuf>,
    /// One-time enrolment token, used only while `node_id` is empty.
    pub enroll_token: Option<EnrollToken>,
    /// A file holding the enrolment token (left by the node setup); read
    /// when `enroll_token` is unset, deleted once the node has enrolled.
    pub enroll_token_file: Option<PathBuf>,
    /// Where this computer's code is published, so that any control machine
    /// can find it and ask for access. Used only with `window`.
    pub codes: CodeDirectory,
    /// The local channel for the Spawn window, where people accept and end
    /// access. `None`: only the control machine above, no questions.
    pub window: Option<Address>,
    /// The program that captures the screen, for control machines the person
    /// lets see it: the Spawn window's.
    pub screen_program: PathBuf,
    /// The folder for files that go between support and the person here.
    pub shared_files: PathBuf,
    /// How to update the installed program; `None` leaves that to people.
    pub updates: Option<Updates>,
    /// Heartbeat interval.
    pub heartbeat: Duration,
    /// Reconnect backoff floor.
    pub backoff_min: Duration,
    /// Reconnect backoff ceiling.
    pub backoff_max: Duration,
    /// How long a request to connect stays on the screen.
    pub answer_time: Duration,
}

impl AgentConfig {
    /// Settings with the spec defaults (public relays, 30 s heartbeat,
    /// 1 s → 60 s backoff).
    #[must_use]
    pub fn new(orchestrator_key: PublicKeyBytes, orchestrator: String, key_file: PathBuf) -> Self {
        Self {
            orchestrator_key: Some(orchestrator_key),
            orchestrator,
            ..Self::by_code(key_file)
        }
    }

    /// The same settings for a computer that belongs to no control machine:
    /// it can only be reached by its code.
    #[must_use]
    pub fn by_code(key_file: PathBuf) -> Self {
        Self {
            orchestrator_key: None,
            orchestrator: String::new(),
            relays: Relays::Public,
            key_file,
            node_id: NodeId::from(""),
            node_id_file: None,
            enroll_token: None,
            enroll_token_file: None,
            codes: CodeDirectory::Off,
            window: None,
            screen_program: spawn_core::paths::agent_window_exe(),
            shared_files: spawn_core::paths::shared_files_dir(),
            updates: None,
            heartbeat: Duration::from_secs(30),
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            answer_time: Duration::from_secs(120),
        }
    }
}

/// Platform defaults; tests substitute their own.
#[derive(Debug, Clone)]
pub struct Defaults {
    /// The settings file the node setup writes.
    pub config_file: PathBuf,
    /// The key file.
    pub key_file: PathBuf,
}

impl Defaults {
    /// The installed locations.
    #[must_use]
    pub fn platform() -> Self {
        Self {
            config_file: paths::agent_config_file(),
            key_file: default_key_file(),
        }
    }
}

/// What the command line asked for.
#[derive(Debug)]
pub enum Command {
    /// No arguments: install from this setup file, or show the status.
    DoubleClick,
    /// Run in the foreground.
    Run(Box<AgentConfig>),
    /// Run under the service manager with the installed settings.
    Service,
    /// Install from this setup file.
    Install {
        /// Wait for Enter before closing.
        pause: bool,
        /// Set in the elevated copy (Windows).
        elevated_request: Option<PathBuf>,
    },
    /// Remove the agent.
    Uninstall {
        /// Also delete the key and enrolment.
        purge: bool,
        /// Wait for Enter before closing.
        pause: bool,
        /// Set in the elevated copy (Windows).
        elevated_request: Option<PathBuf>,
    },
    /// Show this computer's connect code, for the person at it.
    Code {
        /// Wait for Enter before closing.
        pause: bool,
    },
    /// Answer requests to connect in a terminal.
    Accept,
    /// End everyone's access, or that of the one with this number.
    EndAccess(Option<String>),
    /// Install the newest version.
    Update,
    /// Ask for help.
    AskForHelp(String),
    /// Join a server by its number.
    Join(String),
    /// Show the installation status.
    Status,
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
    #[error("missing {flag} (or {env}, or a settings file)")]
    Missing {
        /// Flag name.
        flag: &'static str,
        /// Environment variable.
        env: &'static str,
    },
    /// A flag is unknown or lacks its value.
    #[error("bad argument: {0}")]
    BadArgument(String),
    /// The control key is malformed.
    #[error("invalid --orchestrator-key (expected 64 hex characters)")]
    BadKey,
    /// The relay setting is malformed.
    #[error("invalid --relay (use default, disabled, or https:// relay URLs)")]
    BadRelay,
    /// The code directory setting is malformed.
    #[error("invalid code_directory (use default, off, or an https:// address)")]
    BadDirectory,
    /// The settings for updates are wrong.
    #[error("invalid {0}")]
    BadUpdates(&'static str),
    /// The settings file is malformed or unreadable.
    #[error(transparent)]
    File(#[from] spawn_core::conf::ConfError),
}

/// Default key file location for the platform.
#[must_use]
pub fn default_key_file() -> PathBuf {
    paths::agent_data_dir().join("node.key")
}

/// The enrolment token file next to the key.
#[must_use]
pub fn enroll_token_file(key_file: &Path) -> PathBuf {
    key_file.with_file_name("enroll.token")
}

/// Where the agent using `key_file` keeps the computer's connect code: the
/// place everyone on the computer can read for the installed agent, else
/// (testing) next to the key.
#[must_use]
pub fn connect_code_file(key_file: &Path) -> PathBuf {
    if key_file == default_key_file() {
        paths::connect_code_file()
    } else {
        key_file.with_file_name("connect-code.txt")
    }
}

fn subcommand(name: &str, args: impl Iterator<Item = String>) -> Result<Command, ConfigError> {
    let (mut purge, mut pause, mut elevated_request) = (false, false, None);
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--purge" if name == "uninstall" => purge = true,
            "--pause" => pause = true,
            "--elevated-request" if name != "code" => {
                elevated_request = Some(PathBuf::from(args.next().ok_or_else(|| {
                    ConfigError::BadArgument("--elevated-request needs a value".into())
                })?));
            }
            other => return Err(ConfigError::BadArgument(other.to_owned())),
        }
    }
    Ok(match name {
        "install" => Command::Install {
            pause,
            elevated_request,
        },
        "uninstall" => Command::Uninstall {
            purge,
            pause,
            elevated_request,
        },
        "service" => Command::Service,
        "code" => Command::Code { pause },
        "accept" => Command::Accept,
        "update" => Command::Update,
        _ => Command::Status,
    })
}

/// Parses flags (excluding the program name), falling back to `env`, then
/// to the settings file.
///
/// # Errors
/// [`ConfigError`] for unknown flags, missing values or bad settings.
pub fn parse(
    args: impl IntoIterator<Item = String>,
    env: impl Fn(&str) -> Option<String>,
    defaults: &Defaults,
) -> Result<Command, ConfigError> {
    parse_with(args, env, defaults, None)
}

fn parse_with(
    args: impl IntoIterator<Item = String>,
    env: impl Fn(&str) -> Option<String>,
    defaults: &Defaults,
    mut window: Option<Address>,
) -> Result<Command, ConfigError> {
    let mut args = args.into_iter().peekable();
    match args.peek().map(String::as_str) {
        None => return Ok(Command::DoubleClick),
        Some("help-me") => {
            let text: Vec<String> = args.skip(1).collect();
            if text.is_empty() {
                return Err(ConfigError::BadArgument(
                    "help-me needs a few words about the problem".into(),
                ));
            }
            return Ok(Command::AskForHelp(text.join(" ")));
        }
        // The number may be typed in its groups, as it is shown.
        Some("join") => {
            let number: Vec<String> = args.skip(1).collect();
            if number.is_empty() {
                return Err(ConfigError::BadArgument("join needs a number".into()));
            }
            return Ok(Command::Join(number.join(" ")));
        }
        Some("end-access") => {
            let number: Vec<String> = args.skip(1).collect();
            // An option is a mistake here, not a number.
            if let Some(option) = number.iter().find(|part| part.starts_with('-')) {
                return Err(ConfigError::BadArgument(option.clone()));
            }
            return Ok(Command::EndAccess(
                (!number.is_empty()).then(|| number.join(" ")),
            ));
        }
        Some(
            name @ ("install" | "uninstall" | "service" | "status" | "code" | "accept" | "update"),
        ) => {
            let name = name.to_owned();
            args.next();
            return subcommand(&name, args);
        }
        _ => {}
    }

    let mut orchestrator = env("SPAWN_ORCHESTRATOR");
    let mut control_key = env("SPAWN_ORCHESTRATOR_KEY");
    let mut relay = env("SPAWN_RELAY");
    let mut key_file = env("SPAWN_KEY_FILE").map(PathBuf::from);
    let mut enroll_token = env("SPAWN_ENROLL_TOKEN");
    let mut config_file = env("SPAWN_AGENT_CONFIG").map(PathBuf::from);
    let mut print_fingerprint = false;

    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| ConfigError::BadArgument(format!("{name} needs a value")))
        };
        match arg.as_str() {
            "--config" => config_file = Some(PathBuf::from(value("--config")?)),
            "--orchestrator" => orchestrator = Some(value("--orchestrator")?),
            "--orchestrator-key" => control_key = Some(value("--orchestrator-key")?),
            "--relay" => relay = Some(value("--relay")?),
            "--key-file" => key_file = Some(PathBuf::from(value("--key-file")?)),
            "--enroll" => enroll_token = Some(value("--enroll")?),
            "--window" => window = Some(Address::custom(&value("--window")?)),
            "--print-fingerprint" => print_fingerprint = true,
            "--version" | "-V" => return Ok(Command::Version),
            "--help" | "-h" => return Ok(Command::Help),
            other => return Err(ConfigError::BadArgument(other.to_owned())),
        }
    }

    let explicit_file = config_file.is_some();
    let conf = Conf::load(&config_file.unwrap_or_else(|| defaults.config_file.clone()))?;
    if explicit_file && conf.is_none() {
        return Err(ConfigError::BadArgument("--config: file not found".into()));
    }
    let conf = conf.unwrap_or_default();
    let orchestrator = orchestrator.or_else(|| conf.get("orchestrator").map(str::to_owned));
    let control_key = control_key.or_else(|| conf.get("orchestrator_key").map(str::to_owned));
    let relay = relay.or_else(|| conf.get("relay").map(str::to_owned));
    let key_file = key_file
        .or_else(|| conf.get("key_file").map(PathBuf::from))
        .unwrap_or_else(|| defaults.key_file.clone());

    if print_fingerprint {
        return Ok(Command::PrintFingerprint(key_file));
    }
    // Without a control machine, only a window (or `spawn-agent accept`) can
    // let anybody in.
    if control_key.is_none() && window.is_none() {
        return Err(ConfigError::Missing {
            flag: "--orchestrator-key",
            env: "SPAWN_ORCHESTRATOR_KEY",
        });
    }
    let control_key = control_key
        .map(|key| net::parse_key(&key).map_err(|_| ConfigError::BadKey))
        .transpose()?;
    let relays = relay
        .as_deref()
        .map(str::parse::<Relays>)
        .transpose()
        .map_err(|_| ConfigError::BadRelay)?
        .unwrap_or_default();

    let mut config = AgentConfig::by_code(key_file);
    config.orchestrator_key = control_key;
    config.orchestrator = orchestrator.unwrap_or_default();
    config.codes = match conf.get("code_directory") {
        Some(codes) => codes.parse().map_err(|_| ConfigError::BadDirectory)?,
        None => CodeDirectory::for_relays(&relays),
    };
    config.relays = relays;
    config.updates = Source::from_conf(&conf)
        .map_err(ConfigError::BadUpdates)?
        .and_then(Updates::of);
    config.window = window;
    config.node_id_file = Some(host::node_id_file(&config.key_file));
    config.enroll_token_file = Some(enroll_token_file(&config.key_file));
    config.enroll_token = enroll_token
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty())
        .map(EnrollToken::new);
    Ok(Command::Run(Box::new(config)))
}

/// The installed settings, for `spawn-agent service`.
///
/// # Errors
/// [`ConfigError`] if the settings file is missing or incomplete.
pub fn installed(defaults: &Defaults) -> Result<AgentConfig, ConfigError> {
    let config = defaults.config_file.display().to_string();
    let window = Some(Address::installed());
    match parse_with(["--config".to_owned(), config], |_| None, defaults, window)? {
        Command::Run(config) => Ok(*config),
        _ => Err(ConfigError::BadArgument("unexpected settings".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    const KEY: &str = "abababababababababababababababababababababababababababababababab";

    fn defaults(dir: &Path) -> Defaults {
        Defaults {
            config_file: dir.join("agent.conf"),
            key_file: dir.join("node.key"),
        }
    }

    #[test]
    fn flags_override_environment() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = parse(
            args(&["--orchestrator", "flag:4433", "--key-file", "k"]),
            |name| match name {
                "SPAWN_ORCHESTRATOR" => Some("env:4433".into()),
                "SPAWN_ORCHESTRATOR_KEY" => Some(KEY.into()),
                _ => None,
            },
            &defaults(dir.path()),
        )
        .unwrap();
        let Command::Run(config) = cmd else {
            panic!("expected run")
        };
        assert_eq!(config.orchestrator, "flag:4433");
        assert_eq!(config.key_file, PathBuf::from("k"));
        assert_eq!(config.heartbeat, Duration::from_secs(30));
        assert_eq!(config.node_id_file, Some(PathBuf::from("node.id")));
        assert_eq!(
            config.enroll_token_file,
            Some(PathBuf::from("enroll.token"))
        );
        assert!(config.enroll_token.is_none());
    }

    #[test]
    fn the_settings_file_fills_in_what_flags_leave_out() {
        let dir = tempfile::tempdir().unwrap();
        let defaults = defaults(dir.path());
        std::fs::write(
            &defaults.config_file,
            format!(
                "orchestrator = 10.0.0.5:4433, ctl:4433\norchestrator_key = {KEY}\nrelay = disabled\n"
            ),
        )
        .unwrap();
        let config = installed(&defaults).unwrap();
        assert_eq!(config.orchestrator, "10.0.0.5:4433, ctl:4433");
        assert_eq!(config.orchestrator_key.unwrap().to_hex(), KEY);
        assert!(config.window.is_some());
        assert_eq!(config.relays, Relays::Disabled);
        assert_eq!(config.key_file, defaults.key_file);

        let Command::Run(config) = parse(
            args(&[
                "--orchestrator",
                "x:1",
                "--relay",
                "https://relay.example.com/",
            ]),
            |_| None,
            &defaults,
        )
        .unwrap() else {
            panic!("expected run")
        };
        assert_eq!(config.orchestrator, "x:1", "flags win over the file");
        assert_eq!(
            config.relays,
            Relays::Custom(vec!["https://relay.example.com/".into()])
        );
    }

    /// The public client setup file: no control machine, only the code.
    #[test]
    fn an_installed_client_needs_no_control_machine() {
        let dir = tempfile::tempdir().unwrap();
        let defaults = defaults(dir.path());
        std::fs::write(&defaults.config_file, "relay = default\n").unwrap();
        let config = installed(&defaults).unwrap();
        assert_eq!(config.orchestrator_key, None);
        assert!(config.window.is_some(), "someone has to be able to accept");
        assert_eq!(config.codes, CodeDirectory::for_relays(&Relays::Public));

        // A damaged key is an error, never "no control machine".
        std::fs::write(&defaults.config_file, "orchestrator_key = 12\n").unwrap();
        assert!(matches!(installed(&defaults), Err(ConfigError::BadKey)));
    }

    #[test]
    fn enrolment_token_comes_from_flag_or_environment_and_is_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let token = "se_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        for (list, env_token) in [
            (vec!["--enroll", token], None),
            (vec!["--key-file", "k"], Some(token)),
        ] {
            let cmd = parse(
                args(&list),
                |name| match name {
                    "SPAWN_ORCHESTRATOR" => Some("o:4433".into()),
                    "SPAWN_ORCHESTRATOR_KEY" => Some(KEY.into()),
                    "SPAWN_ENROLL_TOKEN" => env_token.map(str::to_owned),
                    _ => None,
                },
                &defaults(dir.path()),
            )
            .unwrap();
            let Command::Run(config) = cmd else {
                panic!("expected run")
            };
            assert_eq!(config.enroll_token.as_ref().unwrap().expose(), token);
            assert!(!format!("{config:?}").contains(token));
        }
    }

    #[test]
    fn the_code_is_public_only_for_the_installed_agent() {
        assert_eq!(
            connect_code_file(&default_key_file()),
            paths::connect_code_file()
        );
        assert_eq!(
            connect_code_file(Path::new("data/node.key")),
            PathBuf::from("data/connect-code.txt")
        );
    }

    #[test]
    fn missing_and_bad_settings_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let defaults = defaults(dir.path());
        assert!(matches!(
            parse(args(&["--key-file", "k"]), |_| None, &defaults),
            Err(ConfigError::Missing { .. })
        ));
        assert!(matches!(
            parse(args(&["--orchestrator-key", "nope"]), |_| None, &defaults),
            Err(ConfigError::BadKey)
        ));
        assert!(matches!(
            parse(
                args(&["--orchestrator-key", KEY, "--relay", "not a url"]),
                |_| None,
                &defaults
            ),
            Err(ConfigError::BadRelay)
        ));
        assert!(matches!(
            parse(args(&["--bogus"]), |_| None, &defaults),
            Err(ConfigError::BadArgument(_))
        ));
        assert!(installed(&defaults).is_err(), "no settings file");
    }

    #[test]
    fn subcommands_and_no_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let defaults = defaults(dir.path());
        assert!(matches!(
            parse(args(&[]), |_| None, &defaults),
            Ok(Command::DoubleClick)
        ));
        assert!(matches!(
            parse(args(&["install", "--pause"]), |_| None, &defaults),
            Ok(Command::Install {
                pause: true,
                elevated_request: None
            })
        ));
        assert!(matches!(
            parse(args(&["uninstall", "--purge"]), |_| None, &defaults),
            Ok(Command::Uninstall { purge: true, .. })
        ));
        assert!(matches!(
            parse(args(&["install", "--purge"]), |_| None, &defaults),
            Err(ConfigError::BadArgument(_))
        ));
        assert!(matches!(
            parse(args(&["code", "--pause"]), |_| None, &defaults),
            Ok(Command::Code { pause: true })
        ));
        assert!(matches!(
            parse(args(&["code", "--purge"]), |_| None, &defaults),
            Err(ConfigError::BadArgument(_))
        ));
        assert!(matches!(
            parse(args(&["service"]), |_| None, &defaults),
            Ok(Command::Service)
        ));
        assert!(matches!(
            parse(args(&["end-access"]), |_| None, &defaults),
            Ok(Command::EndAccess(None))
        ));
        assert!(matches!(
            parse(args(&["end-access", "204", "118", "733"]), |_| None, &defaults),
            Ok(Command::EndAccess(Some(number))) if number == "204 118 733"
        ));
        assert!(matches!(
            parse(args(&["end-access", "--help"]), |_| None, &defaults),
            Err(ConfigError::BadArgument(_))
        ));
        assert!(matches!(
            parse(args(&["--print-fingerprint"]), |_| None, &defaults),
            Ok(Command::PrintFingerprint(_))
        ));
    }
}
