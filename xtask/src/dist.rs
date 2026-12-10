//! `cargo xtask dist`: builds the release programs and assembles the one
//! file to distribute, the control setup, which carries the agent programs
//! for node setup files.
//!
//! - Windows host: `dist/Spawn Control Setup.exe`, carrying the Windows agent
//!   and (through Docker) the Linux agent.
//! - Linux host: `dist/spawn-control-setup-linux-x86_64`, carrying the Linux
//!   agent.
//!
//! `--no-linux` skips the Docker build of the Linux agent on Windows.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use crate::workspace_root;

const MAGIC: &[u8; 8] = b"SPWNBDL1";
const RUST_IMAGE: &str = "rust:1.97.1";

/// Appends `entries` to `exe` in `spawn_core::bundle` format.
pub fn assemble(exe: &[u8], entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = exe.to_vec();
    let mut index = Vec::new();
    for (name, data) in entries {
        out.extend_from_slice(data);
        let name_len = u16::try_from(name.len()).unwrap_or(u16::MAX);
        index.extend_from_slice(&name_len.to_le_bytes());
        index.extend_from_slice(&name.as_bytes()[..usize::from(name_len)]);
        index.extend_from_slice(&(data.len() as u64).to_le_bytes());
    }
    out.extend_from_slice(&index);
    out.extend_from_slice(&(index.len() as u64).to_le_bytes());
    out.extend_from_slice(MAGIC);
    out
}

fn cargo(args: &[&str]) -> Result<(), String> {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args(args)
        .current_dir(workspace_root())
        .status()
        .map_err(|err| format!("cannot run cargo: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("cargo {} failed ({status})", args.join(" ")))
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|err| format!("cannot read {}: {err}", path.display()))
}

fn cargo_home() -> PathBuf {
    env::var_os("CARGO_HOME").map_or_else(
        || {
            env::var_os("USERPROFILE")
                .or_else(|| env::var_os("HOME"))
                .map_or_else(|| PathBuf::from("."), PathBuf::from)
                .join(".cargo")
        },
        PathBuf::from,
    )
}

/// Builds the Linux agent in Docker; returns its bytes.
fn linux_agent(root: &Path) -> Result<Vec<u8>, String> {
    let out = root.join("target").join("linux-out");
    fs::create_dir_all(&out).map_err(|err| format!("cannot create {}: {err}", out.display()))?;
    println!("dist: building the Linux agent in Docker ({RUST_IMAGE})…");
    let status = Command::new("docker")
        .args(["run", "--rm"])
        .arg("-v")
        .arg(format!("{}:/src:ro", root.display()))
        .arg("-v")
        .arg(format!("{}:/out", out.display()))
        .arg("-v")
        .arg(format!(
            "{}:/usr/local/cargo/registry",
            cargo_home().join("registry").display()
        ))
        .args([
            "-v",
            "spawn-linux-target:/build",
            "-e",
            "CARGO_TARGET_DIR=/build",
            "-w",
            "/src",
            // Use the image's toolchain as is, so the build never goes online for it.
            "-e",
            "RUSTUP_TOOLCHAIN=1.97.1",
        ])
        .arg(RUST_IMAGE)
        .args([
            "sh",
            "-c",
            "cargo build --release --locked -p spawn-agent && cp /build/release/spawn-agent /out/",
        ])
        .status()
        .map_err(|err| {
            format!("cannot run docker ({err}); use --no-linux to skip the Linux agent")
        })?;
    if !status.success() {
        return Err(format!(
            "the Docker build failed ({status}); use --no-linux to skip it"
        ));
    }
    read(&out.join("spawn-agent"))
}

fn size(bytes: usize) -> String {
    #[allow(
        clippy::cast_precision_loss,
        reason = "display only; sizes are far below 2^52"
    )]
    let mb = bytes as f64 / 1_000_000.0;
    format!("{mb:.1} MB")
}

/// Runs the task.
pub fn run(args: &[String]) -> ExitCode {
    match build(args.iter().any(|arg| arg == "--no-linux")) {
        Ok(file) => {
            println!("\ndist: ready: {}", file.display());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("dist: {err}");
            ExitCode::FAILURE
        }
    }
}

fn build(skip_linux: bool) -> Result<PathBuf, String> {
    let root = workspace_root();
    let exe = env::consts::EXE_SUFFIX;
    println!("dist: building the agent and the control program (release)…");
    cargo(&["build", "--release", "--locked", "-p", "spawn-agent"])?;
    cargo(&[
        "build",
        "--profile",
        "release-server",
        "--locked",
        "-p",
        "spawn-orchestrator",
    ])?;

    let host_agent = read(
        &root
            .join("target")
            .join("release")
            .join(format!("spawn-agent{exe}")),
    )?;
    let control = read(
        &root
            .join("target")
            .join("release-server")
            .join(format!("spawn{exe}")),
    )?;
    let mut entries: Vec<(&str, Vec<u8>)> = Vec::new();
    let file_name = if cfg!(windows) {
        entries.push(("agent-windows-x86_64", host_agent));
        if !skip_linux {
            entries.push(("agent-linux-x86_64", linux_agent(&root)?));
        }
        "Spawn Control Setup.exe"
    } else {
        entries.push(("agent-linux-x86_64", host_agent));
        "spawn-control-setup-linux-x86_64"
    };

    let borrowed: Vec<(&str, &[u8])> = entries.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    let setup = assemble(&control, &borrowed);
    let dist = root.join("dist");
    fs::create_dir_all(&dist).map_err(|err| format!("cannot create {}: {err}", dist.display()))?;
    let path = dist.join(file_name);
    fs::write(&path, &setup).map_err(|err| format!("cannot write {}: {err}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o755));
    }
    println!("dist: control program {}", size(control.len()));
    for (name, data) in &entries {
        println!("dist:   + {name} {}", size(data.len()));
    }
    println!("dist: {file_name} {}", size(setup.len()));
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_format_matches_spawn_core() {
        let bytes = assemble(
            b"program",
            &[("agent-windows-x86_64", b"agent"), ("x", b"")],
        );
        let bundle = spawn_core::bundle::Bundle::parse(&bytes).unwrap();
        assert_eq!(bundle.exe, b"program");
        assert_eq!(bundle.get("agent-windows-x86_64"), Some(&b"agent"[..]));
        assert_eq!(bundle.get("x"), Some(&b""[..]));
    }
}
