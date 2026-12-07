//! `spawn`: the CLI that technicians and Claude Code use (SPAWN.md §4.4).
//!
//! Contract: results go to stdout (JSON with `--json`), diagnostics to stderr,
//! and the process exits with a [`spawn_api::ExitCode`].

use clap::Parser;
use spawn_api::{ApiError, ErrorCode};

/// Claude-driven remote support and multi-machine build orchestration.
#[derive(Debug, Parser)]
#[command(name = "spawn", version)]
struct Cli {
    /// Emit machine-readable JSON (stable schema, see docs/json-schemas).
    #[arg(long, global = true)]
    json: bool,
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();

    // Sprint 0: no subcommands yet (they arrive from S4).
    let err = ApiError::new(
        ErrorCode::ValidationFailed,
        "no commands are implemented yet",
    );
    report(&err, cli.json);
    err.code().exit_code().into()
}

/// Prints an error: the envelope on stdout with `--json`, a line on stderr otherwise.
fn report(err: &ApiError, json: bool) {
    if json {
        match serde_json::to_string(err) {
            Ok(text) => println!("{text}"),
            Err(ser) => eprintln!(
                "spawn: {} (and failed to encode JSON: {ser})",
                err.error.message
            ),
        }
    } else {
        eprintln!("spawn: {}", err.error.message);
    }
}
