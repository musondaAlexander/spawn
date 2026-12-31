//! `spawn-agent`: the node service (SPAWN.md §4.1). Wiring only.
//!
//! A node setup file is this program with a join code appended: running it
//! with no arguments (double-click) installs the agent as a service.

use std::{process::ExitCode, sync::Arc};

use spawn_agent::{
    AgentConfig, Status, Stop,
    config::{self, Command, Defaults, USAGE},
    console, setup, start_over,
};
use spawn_core::{
    identity::{NodeIdentity, connect_code},
    install,
    telemetry::{self, LogFormat, LogOutput},
};
use tokio::sync::watch;

fn main() -> ExitCode {
    let defaults = Defaults::platform();
    let command = match config::parse(
        std::env::args().skip(1),
        |name| std::env::var(name).ok(),
        &defaults,
    ) {
        Ok(command) => command,
        Err(err) => {
            eprintln!("spawn-agent: {err}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    match command {
        Command::Help => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Command::Version => {
            println!("spawn-agent {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Command::PrintFingerprint(key_file) => match NodeIdentity::load_or_create(&key_file) {
            Ok((identity, _)) => {
                println!("{}", identity.fingerprint());
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("spawn-agent: {err}");
                ExitCode::FAILURE
            }
        },
        Command::DoubleClick => {
            let code = if setup::is_setup_file() {
                install::with_admin_rights(&["install"], None, setup::install)
            } else {
                println!("{}", setup::status());
                0
            };
            install::pause();
            exit(code)
        }
        Command::Install {
            pause,
            elevated_request,
        } => {
            let code = install::with_admin_rights(
                &["install"],
                elevated_request.as_deref(),
                setup::install,
            );
            if pause {
                install::pause();
            }
            exit(code)
        }
        Command::Uninstall {
            purge,
            pause,
            elevated_request,
        } => {
            let args: &[&str] = if purge {
                &["uninstall", "--purge"]
            } else {
                &["uninstall"]
            };
            let code = install::with_admin_rights(
                args,
                elevated_request.as_deref(),
                |invoker, progress| setup::uninstall(invoker, progress, purge),
            );
            if pause {
                install::pause();
            }
            exit(code)
        }
        Command::Code { pause } => {
            let (text, found) = setup::code_text();
            println!("{text}");
            if pause {
                install::pause();
            }
            exit(i32::from(!found))
        }
        Command::Accept => match console::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("{message}");
                ExitCode::FAILURE
            }
        },
        Command::EndAccess(number) => match console::end_access(number.as_deref()) {
            Ok(message) => {
                println!("{message}");
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("{message}");
                ExitCode::FAILURE
            }
        },
        Command::Update => match console::update() {
            Ok(message) => {
                println!("{message}");
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("{message}");
                ExitCode::FAILURE
            }
        },
        Command::AskForHelp(text) => match console::help_me(&text) {
            Ok(message) => {
                println!("{message}");
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("{message}");
                ExitCode::FAILURE
            }
        },
        Command::Join(number) => match console::join(&number) {
            Ok(message) => {
                println!("{message}");
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("{message}");
                ExitCode::FAILURE
            }
        },
        Command::Status => {
            println!("{}", setup::status());
            ExitCode::SUCCESS
        }
        Command::Service => service(&defaults),
        Command::Run(config) => {
            if let Err(err) =
                telemetry::init("spawn-agent", env!("CARGO_PKG_VERSION"), LogFormat::Json)
            {
                eprintln!("spawn-agent: {err}");
                return ExitCode::FAILURE;
            }
            exit(run_agent(&config, ctrl_c_or_term()))
        }
    }
}

fn exit(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// Runs under the service manager with the installed settings.
fn service(defaults: &Defaults) -> ExitCode {
    let output = if cfg!(windows) {
        LogOutput::File(spawn_core::paths::agent_data_dir().join("agent.log"))
    } else {
        LogOutput::Stderr
    };
    if let Err(err) = telemetry::init_to(
        "spawn-agent",
        env!("CARGO_PKG_VERSION"),
        LogFormat::Json,
        &output,
    ) {
        eprintln!("spawn-agent: {err}");
        return ExitCode::FAILURE;
    }
    let config = match config::installed(defaults) {
        Ok(config) => config,
        Err(err) => {
            tracing::error!(%err, "cannot read the installed settings");
            return ExitCode::from(2);
        }
    };

    #[cfg(windows)]
    {
        let result = install::run_service(spawn_core::paths::AGENT_SERVICE, move |stop| {
            let shutdown = async {
                let _ = tokio::task::spawn_blocking(move || stop.wait()).await;
            };
            u32::try_from(run_agent(&config, shutdown)).unwrap_or(1)
        });
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(%err, "cannot run as a service");
                eprintln!("spawn-agent: {err}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(windows))]
    exit(run_agent(&config, ctrl_c_or_term()))
}

/// Ctrl-C, or SIGTERM on Unix (systemd stop).
async fn ctrl_c_or_term() {
    #[cfg(unix)]
    {
        let term = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut signal) => {
                    signal.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = term => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    tracing::info!("shutdown requested");
}

/// Loads (or creates) this computer's identity and publishes what everyone
/// on the computer may see of it: the fingerprint and the connect code.
fn load_identity(config: &AgentConfig) -> Option<Arc<NodeIdentity>> {
    match NodeIdentity::load_or_create(&config.key_file) {
        Ok((identity, created)) => {
            tracing::info!(
                fingerprint = %identity.fingerprint(),
                created,
                key_file = %config.key_file.display(),
                "node identity loaded"
            );
            let public = config.key_file.with_file_name(setup::FINGERPRINT_FILE);
            if let Err(err) = std::fs::write(&public, format!("{}\n", identity.fingerprint())) {
                tracing::warn!(%err, file = %public.display(), "cannot write the fingerprint file");
            }
            let code = config::connect_code_file(&config.key_file);
            if let Err(err) = setup::write_code(&code, &connect_code(&identity.public_key())) {
                tracing::warn!(%err, file = %code.display(), "cannot write the connect code file");
            }
            Some(Arc::new(identity))
        }
        Err(err) => {
            tracing::error!(%err, "cannot load node identity");
            None
        }
    }
}

/// Runs the agent; returns the exit code (0 stopped, 1 error, 3 revoked,
/// 4 enrolment refused).
fn run_agent(config: &AgentConfig, shutdown: impl Future<Output = ()>) -> i32 {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!(%err, "cannot start runtime");
            return 1;
        }
    };
    runtime.block_on(async {
        tokio::pin!(shutdown);
        loop {
            let Some(identity) = load_identity(config) else {
                return 1;
            };
            let (status, _) = watch::channel(Status::default());
            let stop = spawn_agent::run(config.clone(), identity, status, shutdown.as_mut()).await;
            match stop {
                Ok(Stop::Shutdown) => return 0,
                Ok(Stop::Revoked) => return 3,
                Ok(Stop::EnrollRefused) => return 4,
                Ok(Stop::NewCode) => {
                    if let Err(err) = start_over(&config.key_file) {
                        tracing::error!(%err, "cannot replace this computer's key");
                        return 1;
                    }
                }
                Err(err) => {
                    tracing::error!(%err, "agent stopped");
                    return 1;
                }
            }
        }
    })
}
