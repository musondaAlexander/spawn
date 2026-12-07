//! `spawn-agent`: the node service (SPAWN.md §4.1).
//!
//! Sprint 0 stub: initialises telemetry and exits. Transport arrives in S2,
//! service registration in S5.

use std::process::ExitCode;

use spawn_core::telemetry::{self, LogFormat};

fn main() -> ExitCode {
    if let Err(err) = telemetry::init("spawn-agent", env!("CARGO_PKG_VERSION"), LogFormat::Json) {
        eprintln!("spawn-agent: {err}");
        return ExitCode::FAILURE;
    }
    tracing::info!(
        proto_ver = spawn_proto::PROTO_VER,
        "spawn-agent stub: nothing to do yet"
    );
    ExitCode::SUCCESS
}
