//! `spawn-agent`: the node service (SPAWN.md §4.1). Wiring only.
//!
//! Runs in the foreground with flags/env (see `--help`); service
//! registration and installers arrive in S5.

use std::{process::ExitCode, sync::Arc};

use spawn_agent::{
    Status, Stop,
    config::{self, Command, USAGE},
};
use spawn_core::{
    identity::NodeIdentity,
    telemetry::{self, LogFormat},
};
use tokio::sync::watch;

fn main() -> ExitCode {
    let command = match config::parse(std::env::args().skip(1), |name| std::env::var(name).ok()) {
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
        Command::Run(config) => run(config),
    }
}

fn run(config: config::AgentConfig) -> ExitCode {
    if let Err(err) = telemetry::init("spawn-agent", env!("CARGO_PKG_VERSION"), LogFormat::Json) {
        eprintln!("spawn-agent: {err}");
        return ExitCode::FAILURE;
    }
    let identity = match NodeIdentity::load_or_create(&config.key_file) {
        Ok((identity, created)) => {
            tracing::info!(
                fingerprint = %identity.fingerprint(),
                created,
                key_file = %config.key_file.display(),
                "node identity loaded"
            );
            Arc::new(identity)
        }
        Err(err) => {
            tracing::error!(%err, "cannot load node identity");
            return ExitCode::FAILURE;
        }
    };

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!(%err, "cannot start runtime");
            return ExitCode::FAILURE;
        }
    };
    let (status, _) = watch::channel(Status::default());
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("shutdown requested");
    };

    match runtime.block_on(spawn_agent::run(config, identity, status, shutdown)) {
        Ok(Stop::Shutdown) => ExitCode::SUCCESS,
        Ok(Stop::Revoked) => ExitCode::from(3),
        Ok(Stop::EnrollRefused) => ExitCode::from(4),
        Err(err) => {
            tracing::error!(%err, "agent stopped");
            ExitCode::FAILURE
        }
    }
}
