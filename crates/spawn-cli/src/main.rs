//! `spawn`: the CLI that technicians and Claude Code use (SPAWN.md §4.4).

use clap::Parser;

/// Claude-driven remote support and multi-machine build orchestration.
#[derive(Debug, Parser)]
#[command(name = "spawn", version)]
struct Cli {
    /// Emit machine-readable JSON (stable schema, see docs/json-schemas).
    #[arg(long, global = true)]
    json: bool,
}

fn main() {
    let _cli = Cli::parse();
}
