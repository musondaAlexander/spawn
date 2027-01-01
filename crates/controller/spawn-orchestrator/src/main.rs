//! `spawn`: Spawn Control in one program. The control service, its setup,
//! and every command people and Claude Code type. Wiring only: behaviour
//! lives in the `spawn-orch-*` modules, `spawn-cli`, and this crate's
//! library.
//!
//! Run with no arguments (double-click), it installs Spawn Control on this
//! machine, updates it if this is a newer build, or shows its status.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
    time::Duration,
};

use clap::{Args, Parser, Subcommand};
use spawn_api::{ApiError, ErrorCode};
use spawn_cli::{ClientArgs, ClientCommand, Settings};
use spawn_core::{
    install, paths,
    telemetry::{self, LogFormat, LogOutput},
};
use spawn_orch_kernel::{Db, EventBus, SystemClock};
use spawn_orch_registry::{Registry, Role, Scope};
use spawn_orchestrator::{
    admin::{self, AdminAction},
    dashboard, migrations,
    server::{self, ServeConfig},
    setup::{self, SetupAction},
};

/// Spawn Control: manage and run commands on your machines.
///
/// Run with no arguments to install Spawn Control on this machine (or to
/// update it, if this is a newer build).
#[derive(Debug, Parser)]
#[command(name = "spawn", version)]
struct Cli {
    /// Emit machine-readable JSON (stable schema, see docs/json-schemas).
    #[arg(long, global = true)]
    json: bool,

    #[command(flatten)]
    client: ClientArgs,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Install or update Spawn Control on this machine (what running the
    /// file does). Needs administrator rights; asks for them on Windows.
    Install {
        /// Wait for Enter before closing.
        #[arg(long)]
        pause: bool,
        #[arg(long, hide = true)]
        elevated_request: Option<PathBuf>,
    },
    /// Remove Spawn Control from this machine. The key and database are
    /// kept unless --purge is given.
    Uninstall {
        /// Also delete the key and database.
        #[arg(long)]
        purge: bool,
        /// Wait for Enter before closing.
        #[arg(long)]
        pause: bool,
        #[arg(long, hide = true)]
        elevated_request: Option<PathBuf>,
    },
    /// Show whether Spawn Control is installed and running.
    Status,
    /// Open the dashboard in your browser: connect a new machine with the
    /// code its user reads to you, see your machines, run commands on them.
    Dashboard {
        /// Print the login link instead of opening the browser.
        #[arg(long)]
        no_open: bool,
        /// Keep the window open if something goes wrong (for the Start menu
        /// shortcut, whose window closes with the program).
        #[arg(long, hide = true)]
        pause_on_error: bool,
    },
    /// Make node setup files: copy one to a machine and run it to install
    /// the agent there. No typing needed on the machine.
    NodeInstaller {
        /// Folder for the files [default: this user's Desktop].
        #[arg(long)]
        out: Option<PathBuf>,
        /// How long the files work, e.g. 7d (at most 30d).
        #[arg(long, default_value = "30d")]
        ttl: String,
        /// How many machines may use them.
        #[arg(long, default_value_t = setup::NODE_SETUP_USES)]
        uses: u32,
    },
    /// Run the control service in this window (for testing; the installed
    /// service starts by itself).
    Serve(ServeArgs),
    /// Entry point for the service manager.
    #[command(hide = true)]
    Service(ServeArgs),
    /// Local administration on this machine, without an API token (needs
    /// administrator rights; every action is audited as `system`).
    Admin {
        /// Data directory [default: the installed service's].
        #[arg(long, env = "SPAWN_DATA_DIR", global = true)]
        data_dir: Option<PathBuf>,

        #[command(subcommand)]
        action: AdminCommand,
    },
    #[command(flatten)]
    Client(ClientCommand),
}

#[derive(Debug, Clone, Args)]
struct ServeArgs {
    /// Data directory [default: the installed service's].
    #[arg(long, env = "SPAWN_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// HTTPS API address [default: control.conf, else 127.0.0.1:8443].
    #[arg(long, env = "SPAWN_LISTEN")]
    listen: Option<SocketAddr>,
    /// Node (QUIC) address [default: control.conf, else 0.0.0.0:4433].
    #[arg(long, env = "SPAWN_QUIC_LISTEN")]
    quic_listen: Option<SocketAddr>,
    /// Direct address hints given to nodes, comma-separated [default: detected].
    #[arg(long, env = "SPAWN_ADVERTISE", value_delimiter = ',')]
    advertise: Vec<String>,
    /// Relay servers: default (public), disabled, or https:// URLs
    /// [default: control.conf, else default].
    #[arg(long, env = "SPAWN_RELAY")]
    relay: Option<spawn_orch_relay::Relays>,
}

impl ServeArgs {
    fn resolve(self) -> anyhow::Result<ServeConfig> {
        ServeConfig::resolve(
            self.data_dir,
            self.listen,
            self.quic_listen,
            self.advertise,
            self.relay,
        )
    }
}

#[derive(Debug, Subcommand)]
enum AdminCommand {
    /// Issue an API token for a user (created if new). Printed once.
    CreateToken {
        /// User name.
        #[arg(long)]
        user: String,
        /// Role: admin, technician or viewer.
        #[arg(long)]
        role: Role,
        /// Scope to grant (repeatable). Default: the role's defaults, which
        /// never include node:approve or node:revoke.
        #[arg(long = "scope")]
        scopes: Vec<Scope>,
        /// Lifetime, e.g. 90d, 12h or `never`.
        #[arg(long, default_value = "90d", value_parser = parse_ttl)]
        ttl: Ttl,
    },
    /// Revoke an API token by its id (`t_…`).
    RevokeToken {
        /// Token id.
        token_id: String,
        /// Why (mandatory, audited).
        #[arg(long)]
        reason: String,
    },
    /// Show this server's number, which computers and controllers join with.
    ServerNumber,
    /// List the controllers that asked to join this server.
    Controllers,
    /// Let a controller work through this server. Compare its code first.
    ApproveController {
        /// Controller id (`c_…`).
        controller_id: String,
        /// Why (mandatory, audited).
        #[arg(long)]
        reason: String,
    },
    /// Refuse a controller, or take its access.
    RemoveController {
        /// Controller id (`c_…`).
        controller_id: String,
        /// Why (mandatory, audited).
        #[arg(long)]
        reason: String,
    },
    /// Add a site to the managed list.
    AddSite {
        /// Site id (a-z, 0-9 and '-').
        site_id: String,
        /// Display name.
        name: String,
    },
}

/// A token lifetime: a duration, or never.
#[derive(Debug, Clone, Copy)]
struct Ttl(Option<Duration>);

fn parse_ttl(text: &str) -> Result<Ttl, String> {
    if text == "never" {
        return Ok(Ttl(None));
    }
    spawn_core::time::parse_duration(text)
        .map(|ttl| Ttl(Some(ttl)))
        .map_err(|err| err.to_string())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match cli.command {
        None => double_click(),
        Some(Command::Install {
            pause,
            elevated_request,
        }) => {
            let code = install::with_admin_rights(
                &["install"],
                elevated_request.as_deref(),
                |invoker, progress| {
                    setup::install(invoker, progress).map_err(|err| format!("{err:#}"))
                },
            );
            if pause {
                install::pause();
            }
            exit(code)
        }
        Some(Command::Uninstall {
            purge,
            pause,
            elevated_request,
        }) => {
            let args: &[&str] = if purge {
                &["uninstall", "--purge"]
            } else {
                &["uninstall"]
            };
            let code = install::with_admin_rights(
                args,
                elevated_request.as_deref(),
                |invoker, progress| {
                    setup::uninstall(invoker, progress, purge).map_err(|err| format!("{err:#}"))
                },
            );
            if pause {
                install::pause();
            }
            exit(code)
        }
        Some(Command::Status) => {
            println!("{}", setup::status());
            ExitCode::SUCCESS
        }
        Some(Command::Dashboard {
            no_open,
            pause_on_error,
        }) => {
            let opened = Settings::resolve(&cli.client)
                .and_then(|settings| dashboard::open(&settings, !no_open));
            let failed = opened.is_err();
            let code = spawn_cli::finish(opened, json);
            if failed && pause_on_error {
                install::pause();
            }
            code
        }
        Some(Command::NodeInstaller { out, ttl, uses }) => {
            spawn_cli::finish(node_installer(&cli.client, out, &ttl, uses), json)
        }
        Some(Command::Serve(args)) => run_server(args, false),
        Some(Command::Service(args)) => run_server(args, true),
        Some(Command::Admin { data_dir, action }) => {
            let data_dir = data_dir.unwrap_or_else(paths::control_data_dir);
            run_admin(&data_dir, json, action)
        }
        Some(Command::Client(command)) => spawn_cli::execute(&cli.client, command, json),
    }
}

fn exit(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// No arguments: install, update to a newer build, or otherwise show how to
/// use it.
fn double_click() -> ExitCode {
    let click = match setup::double_click() {
        Ok(click) => click,
        Err(err) => {
            println!("Setup did not start: {err:#}");
            install::pause();
            return ExitCode::FAILURE;
        }
    };
    let describe = |build: Option<&setup::Build>| {
        build.map_or_else(|| "an earlier build".to_owned(), ToString::to_string)
    };
    let note = match click.action {
        SetupAction::Install => None,
        SetupAction::Update => {
            println!(
                "Updating Spawn Control to this setup file's build ({}).\n\
                 Installed now: {}. Your key, database, settings and machines are kept.\n",
                describe(click.this.as_ref()),
                describe(click.installed.as_ref())
            );
            None
        }
        SetupAction::Current => {
            Some("This is the build already installed, so there is nothing to update.".to_owned())
        }
        SetupAction::Older => Some(format!(
            "This setup file ({}) is older than the installed Spawn Control, so nothing\n\
             was changed. Use the newest setup file to update.",
            describe(click.this.as_ref())
        )),
        SetupAction::Unstamped => Some(
            "This program is not a release setup file (it has no build stamp), so the\n\
             installed Spawn Control was left as it is."
                .to_owned(),
        ),
    };
    if let Some(note) = note {
        println!("{}\n\n{note}\n", setup::status());
        println!(
            "In a terminal, use the `spawn` command:\n  \
             spawn dashboard           open the dashboard\n  \
             spawn node-installer      new node setup files on your Desktop\n  \
             spawn --help              everything else\n\n\
             To update, run a newer setup file. To remove Spawn Control, use Apps & Features\n\
             (Windows) or `sudo spawn uninstall`."
        );
        if click.action == SetupAction::Current {
            open_dashboard();
        }
        install::pause();
        return ExitCode::SUCCESS;
    }
    let code = install::with_admin_rights(&["install"], None, |invoker, progress| {
        setup::install(invoker, progress).map_err(|err| format!("{err:#}"))
    });
    if code == 0 {
        open_dashboard();
    }
    install::pause();
    exit(code)
}

/// Opens the app after a double-click, or the dashboard in the browser where
/// there is no app, as the person at the computer.
/// Not from an elevated process (or root), which would run their browser
/// with administrator rights: that one says how to open it instead.
fn open_dashboard() {
    if !cfg!(windows) || install::is_elevated() {
        println!("\nOpen the dashboard with `spawn dashboard` (no administrator rights needed).");
        return;
    }
    if let Some(app) = setup::installed_app() {
        match std::process::Command::new(app).spawn() {
            Ok(_) => {
                println!("\nSpawn Control is open. Later, find it in the Start menu.");
                return;
            }
            Err(err) => println!("\nThe app did not open ({err}), so here is the dashboard."),
        }
    }
    let opened = Settings::resolve(&ClientArgs::default())
        .and_then(|settings| dashboard::open(&settings, true));
    match opened {
        Ok((_, text)) => println!("\n{text}"),
        Err(err) => println!("\nThe dashboard did not open: {}", err.error.message),
    }
}

fn node_installer(
    client: &ClientArgs,
    out: Option<PathBuf>,
    ttl: &str,
    uses: u32,
) -> Result<(serde_json::Value, String), ApiError> {
    let fail = |message: String| ApiError::new(ErrorCode::Internal, message);
    let ttl = spawn_core::time::parse_duration(ttl)
        .map_err(|err| ApiError::new(ErrorCode::ValidationFailed, err.to_string()))?;
    let settings = Settings::resolve(client)?;
    let dir = match out {
        Some(dir) => dir,
        None => install::current_invoker()
            .map(|invoker| invoker.desktop)
            .map_err(|err| fail(err.to_string()))?,
    };
    let (files, created) = setup::make_node_setups(&settings, &dir, ttl, uses, None)
        .map_err(|err| fail(format!("{err:#}")))?;
    let names: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
    let document = serde_json::json!({
        "files": names,
        "token_id": created.token_id,
        "expires_at": created.expires_at,
        "max_uses": created.max_uses,
        "join": created.join,
    });
    let text = format!(
        "Node setup files (valid until {}, up to {} machines):\n  {}\n\n\
         Copy one to each machine and run it (double-click on Windows; `sudo` on Linux).\n\
         Then approve each machine: `spawn node pending`, `spawn node approve <id> ...`.",
        spawn_core::time::format_utc(created.expires_at),
        created.max_uses,
        names.join("\n  "),
    );
    Ok((document, text))
}

/// `serve` (foreground, logs to stderr) or `service` (service manager,
/// logs to a file in the data directory on Windows).
fn run_server(args: ServeArgs, as_service: bool) -> ExitCode {
    let config = match args.resolve() {
        Ok(config) => config,
        Err(err) => {
            eprintln!("spawn: {err:#}");
            return ExitCode::from(2);
        }
    };
    let output = if as_service && cfg!(windows) {
        LogOutput::File(config.data_dir.join("logs").join("spawn.log"))
    } else {
        LogOutput::Stderr
    };
    if let Err(err) =
        telemetry::init_to("spawn", env!("CARGO_PKG_VERSION"), LogFormat::Json, &output)
    {
        eprintln!("spawn: {err}");
        return ExitCode::FAILURE;
    }

    #[cfg(windows)]
    if as_service {
        let result = install::run_service(paths::CONTROL_SERVICE, move |stop| {
            let shutdown = async {
                let _ = tokio::task::spawn_blocking(move || stop.wait()).await;
            };
            u32::from(run_runtime(config.clone(), shutdown) != 0)
        });
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(%err, "cannot run as a service");
                eprintln!("spawn: {err}");
                ExitCode::FAILURE
            }
        };
    }
    exit(run_runtime(config, server::shutdown_signal()))
}

fn run_runtime(config: ServeConfig, shutdown: impl Future<Output = ()> + Send) -> i32 {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!(%err, "cannot start the runtime");
            return 1;
        }
    };
    match runtime.block_on(server::serve(config, shutdown)) {
        Ok(()) => 0,
        Err(err) => {
            tracing::error!(err = format!("{err:#}"), "control service failed");
            eprintln!("spawn: {err:#}");
            1
        }
    }
}

fn run_admin(data_dir: &Path, json: bool, command: AdminCommand) -> ExitCode {
    let action = match command {
        AdminCommand::CreateToken {
            user,
            role,
            scopes,
            ttl,
        } => AdminAction::CreateToken {
            user,
            role,
            scopes,
            ttl: ttl.0,
        },
        AdminCommand::RevokeToken { token_id, reason } => {
            AdminAction::RevokeToken { token_id, reason }
        }
        AdminCommand::AddSite { site_id, name } => AdminAction::AddSite { site_id, name },
        AdminCommand::ServerNumber => {
            let shown = setup::server_number(data_dir).map(|number| {
                let document = serde_json::json!({ "server_number": number });
                (document, number)
            });
            let shown =
                shown.map_err(|err| ApiError::new(ErrorCode::ValidationFailed, format!("{err:#}")));
            return spawn_cli::finish(shown, json);
        }
        AdminCommand::Controllers => AdminAction::Controllers,
        AdminCommand::ApproveController {
            controller_id,
            reason,
        } => AdminAction::ApproveController {
            controller_id,
            reason,
        },
        AdminCommand::RemoveController {
            controller_id,
            reason,
        } => AdminAction::RemoveController {
            controller_id,
            reason,
        },
    };
    let work = async {
        let db = Db::open(&data_dir.join("spawn.db"))
            .await
            .map_err(|err| format!("cannot open the database: {err}"))?;
        db.migrate(migrations())
            .await
            .map_err(|err| format!("cannot migrate the database: {err}"))?;
        let registry = Registry::new(db.clone(), Arc::new(SystemClock), EventBus::new());
        let outcome = admin::run(&registry, action).await;
        db.close().await;
        Ok::<_, String>(outcome)
    };
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| err.to_string())
        .and_then(|runtime| runtime.block_on(work));

    let error = match result {
        Ok(Ok(output)) => {
            if json {
                println!("{}", output.json);
            } else {
                println!("{}", output.text);
            }
            return ExitCode::SUCCESS;
        }
        Ok(Err(err)) => err,
        Err(message) => ApiError::new(ErrorCode::Internal, message),
    };
    spawn_cli::report(&error, json);
    error.code().exit_code().into()
}
