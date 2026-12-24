//! `cargo xtask dist`: builds the release programs and assembles the one
//! file to distribute, the control setup, which carries the agent programs
//! for node setup files.
//!
//! - Windows host: `dist/Spawn Control Setup.exe`, carrying the Windows agent,
//!   the Spawn window and (through Docker) the Linux agent.
//! - Linux host: `dist/spawn-control-setup-linux-x86_64`, carrying the Linux
//!   agent.
//!
//! `--no-linux` skips the Docker build of the Linux agent on Windows.
//! `--with ENTRY=FILE` carries a program built elsewhere, such as
//! `agent-linux-x86_64=spawn-agent`; the release workflow builds each
//! system's programs on that system and gives every setup file all of them.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use crate::workspace_root;

const MAGIC: &[u8; 8] = b"SPWNBDL1";
const RUST_IMAGE: &str = "rust:1.97.1";
/// The build stamp's bundle entry; `spawn` reads it as
/// `spawn_orchestrator::setup::BUILD_ENTRY`, so a double-clicked setup can
/// tell whether it is newer than the installed program.
const BUILD_ENTRY: &str = "build";
/// The Spawn window's entry; `spawn_orchestrator::setup::WINDOW_ENTRY`.
const WINDOW_ENTRY: &str = "window-windows-x86_64";

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// The build stamp: when (seconds since 1970 UTC) and from which commit,
/// marked `-modified` if tracked files had uncommitted changes.
fn stamp(root: &Path, unix: u64) -> String {
    let commit = git(root, &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let modified = git(root, &["status", "--porcelain", "--untracked-files=no"])
        .is_some_and(|changes| !changes.is_empty());
    format!(
        "unix = {unix}\ncommit = {commit}{}\n",
        if modified { "-modified" } else { "" }
    )
}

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

/// Writes `bytes` to `path`. A copy of the old file that is still running
/// (Windows does not let it be overwritten, but allows a rename) is moved
/// aside to `<path>.old` first.
fn replace(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let cannot = |err: std::io::Error| format!("cannot write {}: {err}", path.display());
    match fs::write(path, bytes) {
        Ok(()) => Ok(()),
        Err(err) if path.exists() => {
            let named = |suffix: String| {
                let mut name = path.as_os_str().to_owned();
                name.push(suffix);
                PathBuf::from(name)
            };
            let mut old = named(".old".into());
            // An `.old` that is still running too: a name of its own.
            if fs::remove_file(&old).is_err() && old.exists() {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |since| since.as_secs());
                old = named(format!(".old-{now}"));
            }
            fs::rename(path, &old).map_err(|_| cannot(err))?;
            println!(
                "dist: the old file is in use, so it was moved to {}",
                old.display()
            );
            fs::write(path, bytes).map_err(cannot)
        }
        Err(err) => Err(cannot(err)),
    }
}

/// Runs the task.
pub fn run(args: &[String]) -> ExitCode {
    let built = parse(args).and_then(|(skip_linux, with)| build(skip_linux, &with));
    match built {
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

/// Entries `--with` may add.
const CARRIED: [&str; 3] = ["agent-windows-x86_64", WINDOW_ENTRY, "agent-linux-x86_64"];

/// Whether to skip the Docker build, and the `--with` programs.
type Options = (bool, Vec<(&'static str, PathBuf)>);

fn parse(args: &[String]) -> Result<Options, String> {
    let mut skip_linux = false;
    let mut with = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--no-linux" => skip_linux = true,
            "--with" => {
                let (name, file) = args
                    .next()
                    .and_then(|value| value.split_once('='))
                    .ok_or("--with needs ENTRY=FILE")?;
                let entry = CARRIED
                    .into_iter()
                    .find(|entry| *entry == name)
                    .ok_or_else(|| format!("--with: {name} is not one of {CARRIED:?}"))?;
                with.push((entry, PathBuf::from(file)));
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok((skip_linux, with))
}

fn build(skip_linux: bool, with: &[(&'static str, PathBuf)]) -> Result<PathBuf, String> {
    let root = workspace_root();
    // Read first: a wrong path should not cost a release build.
    let with: Vec<(&str, Vec<u8>)> = with
        .iter()
        .map(|(name, file)| Ok((*name, read(file)?)))
        .collect::<Result<_, String>>()?;
    let exe = env::consts::EXE_SUFFIX;
    println!("dist: building the agent and the control program (release)…");
    cargo(&["build", "--release", "--locked", "-p", "spawn-agent"])?;
    if cfg!(windows) {
        cargo(&["build", "--release", "--locked", "-p", "spawn-tray"])?;
    }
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
        entries.push((
            WINDOW_ENTRY,
            read(
                &root
                    .join("target")
                    .join("release")
                    .join(format!("spawn-tray{exe}")),
            )?,
        ));
        if !skip_linux && !with.iter().any(|(name, _)| *name == "agent-linux-x86_64") {
            entries.push(("agent-linux-x86_64", linux_agent(&root)?));
        }
        "Spawn Control Setup.exe"
    } else {
        entries.push(("agent-linux-x86_64", host_agent));
        "spawn-control-setup-linux-x86_64"
    };
    for (name, data) in with {
        if entries.iter().any(|(own, _)| *own == name) {
            return Err(format!("--with {name}: this build makes its own"));
        }
        entries.push((name, data));
    }
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let build = stamp(&root, unix);
    entries.push((BUILD_ENTRY, build.clone().into_bytes()));

    let borrowed: Vec<(&str, &[u8])> = entries.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    let setup = assemble(&control, &borrowed);
    let dist = root.join("dist");
    fs::create_dir_all(&dist).map_err(|err| format!("cannot create {}: {err}", dist.display()))?;
    let path = dist.join(file_name);
    replace(&path, &setup)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o755));
    }
    println!("dist: control program {}", size(control.len()));
    for (name, data) in &entries {
        if *name == BUILD_ENTRY {
            println!("dist:   + {name}: {}", build.trim().replace('\n', ", "));
        } else {
            println!("dist:   + {name} {}", size(data.len()));
        }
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

    #[test]
    fn options_are_checked_before_anything_is_built() {
        let args = |list: &[&str]| list.iter().map(|&arg| arg.to_owned()).collect::<Vec<_>>();
        assert_eq!(
            parse(&args(&["--no-linux", "--with", "agent-linux-x86_64=a=b"])),
            Ok((true, vec![("agent-linux-x86_64", PathBuf::from("a=b"))]))
        );
        assert_eq!(parse(&[]), Ok((false, Vec::new())));
        for wrong in [
            &["--with"][..],
            &["--with", "agent"],
            &["--with", "x=y"],
            &["--nope"],
        ] {
            assert!(parse(&args(wrong)).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn the_build_stamp_is_a_settings_file_spawn_reads() {
        let text = stamp(&crate::workspace_root(), 1_765_702_800);
        let conf = spawn_core::conf::Conf::parse(&text, BUILD_ENTRY).unwrap();
        assert_eq!(conf.get("unix"), Some("1765702800"));
        assert!(conf.get("commit").is_some_and(|commit| !commit.is_empty()));
    }
}
