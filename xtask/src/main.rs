//! Spawn developer tasks: `cargo xtask <task>`.
//!
//! - `size-check`: GUARD G2, the agent footprint (SPAWN.md §1, §12).
//! - `dist`: builds and assembles the client, controller and server setup
//!   files (see `dist.rs`).
//! - `release-key`, `sign-release`: updates that installed programs accept
//!   (see `release.rs`).
//! - `site`: puts the website together (see `site.rs`).
//!
//! G2 is RELEASE-BLOCKING and OWNED BY THE USER (AGENT.md §3.1). Do not change
//! [`AGENT_MAX_BYTES`] or how the binary is built without explicit sign-off.

mod dist;
mod release;
mod site;

use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

/// Maximum size of the release `spawn-agent` binary: 10 MB (decimal, the
/// strict reading). Raised from 4 MB with the user's sign-off on 2026-12-10
/// for the iroh transport (cross-network connections).
const AGENT_MAX_BYTES: u64 = 10_000_000;

fn main() -> ExitCode {
    match env::args().nth(1).as_deref() {
        Some("size-check") => size_check(),
        Some("dist") => dist::run(&env::args().skip(2).collect::<Vec<_>>()),
        Some("site") => site::run(),
        Some("release-key") => release::key(),
        Some("sign-release") => release::sign(&env::args().skip(2).collect::<Vec<_>>()),
        _ => {
            eprintln!(
                "usage: cargo xtask size-check | dist [--no-linux] [--with ENTRY=FILE] | site \
                 | release-key | sign-release DIR"
            );
            ExitCode::from(2)
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// Builds `spawn-agent` with the shipping release profile and checks its size.
fn size_check() -> ExitCode {
    let root = workspace_root();
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());

    let built = Command::new(cargo)
        .current_dir(&root)
        .args(["build", "-p", "spawn-agent", "--release", "--locked"])
        .status();
    match built {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!("GUARD G2: release build of spawn-agent failed ({status})");
            return ExitCode::FAILURE;
        }
        Err(err) => {
            eprintln!("GUARD G2: could not run cargo: {err}");
            return ExitCode::FAILURE;
        }
    }

    let target_dir =
        env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), PathBuf::from);
    let binary = target_dir
        .join("release")
        .join(format!("spawn-agent{}", env::consts::EXE_SUFFIX));
    let size = match std::fs::metadata(&binary) {
        Ok(meta) => meta.len(),
        Err(err) => {
            eprintln!("GUARD G2: cannot read {}: {err}", binary.display());
            return ExitCode::FAILURE;
        }
    };

    println!(
        "spawn-agent ({}-{}): {size} bytes, limit {AGENT_MAX_BYTES} ({:.1}% used)",
        env::consts::OS,
        env::consts::ARCH,
        percent(size, AGENT_MAX_BYTES),
    );
    if size > AGENT_MAX_BYTES {
        eprintln!("GUARD G2 FAILED: spawn-agent exceeds {AGENT_MAX_BYTES} bytes");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[allow(
    clippy::cast_precision_loss,
    reason = "display only; sizes are far below 2^52"
)]
fn percent(part: u64, whole: u64) -> f64 {
    part as f64 * 100.0 / whole as f64
}
