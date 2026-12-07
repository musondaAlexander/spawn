//! `spawn-tray`: per-user tray UI (SPAWN.md §4.2). Holds no keys, runs no commands.
//!
//! Sprint 0 stub: initialises telemetry and exits. Implemented in S12.

use std::process::ExitCode;

use spawn_core::telemetry::{self, LogFormat};

fn main() -> ExitCode {
    if let Err(err) = telemetry::init("spawn-tray", env!("CARGO_PKG_VERSION"), LogFormat::Pretty) {
        eprintln!("spawn-tray: {err}");
        return ExitCode::FAILURE;
    }
    tracing::info!(
        proto_ver = spawn_proto::PROTO_VER,
        "spawn-tray stub: nothing to do yet"
    );
    ExitCode::SUCCESS
}
