//! `cargo xtask dist`: builds the release programs and assembles the three
//! files to distribute, one per edition:
//!
//! - the **client** setup, for a computer that needs help: the agent, on
//!   Windows inside the Spawn window's program;
//! - the **controller** setup (`Spawn Control Setup.exe`), which carries the
//!   agent programs for node setup files;
//! - the **server** setup, the same with a mark that turns server mode on.
//!
//! A Windows host makes them for Windows and carries the Linux agent, built
//! through Docker. A Linux host makes them for Linux and carries that agent.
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
const RUST_IMAGE: &str = "rust:1.100.0";
/// The build stamp's bundle entry; `spawn` reads it as
/// `spawn_orchestrator::setup::BUILD_ENTRY`, so a double-clicked setup can
/// tell whether it is newer than the installed program.
const BUILD_ENTRY: &str = "build";
/// Marks the server setup; `spawn_orchestrator::setup::SERVER_ENTRY`.
const SERVER_ENTRY: &str = "server-edition";
/// The agent in the client setup, and the client's mark;
/// `spawn_core::join::{AGENT_ENTRY, CLIENT_ENTRY}`.
const AGENT_ENTRY: &str = "agent";
const CLIENT_ENTRY: &str = "client";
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
    cargo_in(&workspace_root(), args)
}

fn cargo_in(folder: &Path, args: &[&str]) -> Result<(), String> {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args(args)
        .current_dir(folder)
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
            "RUSTUP_TOOLCHAIN=1.100.0",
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
        Ok(files) => {
            println!("\ndist: ready:");
            for file in files {
                println!("  {}", file.display());
            }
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

/// The desktop app (Windows): only Windows setup files carry it.
const APP_ENTRY: &str = "app-windows-x86_64";
const APP_FOLDER: &str = "crates/controller/spawn-desktop";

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

/// The client setup: the program the person opens, with the rest appended.
fn client(agent: &[u8], window: Option<&[u8]>, build: &[u8]) -> Vec<u8> {
    match window {
        Some(window) => assemble(window, &[(AGENT_ENTRY, agent), (CLIENT_ENTRY, build)]),
        None => assemble(agent, &[(CLIENT_ENTRY, build)]),
    }
}

/// The file names of the client, controller and server setups.
const FILES: [&str; 3] = if cfg!(windows) {
    [
        "Spawn Client Setup.exe",
        "Spawn Control Setup.exe",
        "Spawn Server Setup.exe",
    ]
} else {
    [
        "spawn-client-setup-linux-x86_64",
        "spawn-control-setup-linux-x86_64",
        "spawn-server-setup-linux-x86_64",
    ]
};

fn build(skip_linux: bool, with: &[(&'static str, PathBuf)]) -> Result<Vec<PathBuf>, String> {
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
        // Its workspace is its own, and Cargo reads the settings of the folder
        // it starts in.
        cargo_in(&root.join(APP_FOLDER), &["build", "--release", "--locked"])?;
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
    let own_agent = host_agent.clone();
    let mut own_window = None;
    if cfg!(windows) {
        entries.push(("agent-windows-x86_64", host_agent));
        let window = read(
            &root
                .join("target")
                .join("release")
                .join(format!("spawn-tray{exe}")),
        )?;
        entries.push((WINDOW_ENTRY, window.clone()));
        own_window = Some(window);
        let app = read(
            &root
                .join("target")
                .join("desktop")
                .join("release")
                .join(format!("spawn-desktop{exe}")),
        )?;
        entries.push((APP_ENTRY, app));
        if !skip_linux && !with.iter().any(|(name, _)| *name == "agent-linux-x86_64") {
            entries.push(("agent-linux-x86_64", linux_agent(&root)?));
        }
    } else {
        entries.push(("agent-linux-x86_64", host_agent));
    }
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

    let mut borrowed: Vec<(&str, &[u8])> =
        entries.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    let controller = assemble(&control, &borrowed);
    borrowed.push((SERVER_ENTRY, b"on"));
    let server = assemble(&control, &borrowed);
    let client = client(&own_agent, own_window.as_deref(), build.as_bytes());

    println!("dist: control program {}", size(control.len()));
    for (name, data) in &entries {
        if *name == BUILD_ENTRY {
            println!("dist:   + {name}: {}", build.trim().replace('\n', ", "));
        } else {
            println!("dist:   + {name} {}", size(data.len()));
        }
    }
    let dist = root.join("dist");
    fs::create_dir_all(&dist).map_err(|err| format!("cannot create {}: {err}", dist.display()))?;
    let mut written = Vec::new();
    for (name, setup) in FILES.into_iter().zip([client, controller, server]) {
        let path = dist.join(name);
        replace(&path, &setup)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o755));
        }
        println!("dist: {name} {}", size(setup.len()));
        written.push(path);
    }
    Ok(written)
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

    /// The programs find their own parts in what is assembled here.
    #[test]
    fn a_client_setup_has_what_the_agent_looks_for() {
        use spawn_core::{bundle::Bundle, join};
        for window in [None, Some(&b"window"[..])] {
            let setup = client(b"agent", window, b"unix = 1\n");
            let bundle = Bundle::parse(&setup).unwrap();
            assert!(bundle.get(join::CLIENT_ENTRY).is_some());
            assert_eq!(bundle.get(join::BUNDLE_ENTRY), None, "it joins nobody");
            let inside = bundle.get(join::AGENT_ENTRY);
            assert_eq!(bundle.exe, window.unwrap_or(b"agent"));
            assert_eq!(inside, window.map(|_| &b"agent"[..]));
        }
    }

    /// The app's own workspace cannot take the version from this one.
    #[test]
    fn the_app_has_the_version_of_spawn() {
        let root = crate::workspace_root();
        let version = |file: PathBuf| {
            let text = fs::read_to_string(file).unwrap();
            text.lines()
                .find(|line| line.starts_with("version = "))
                .map(str::to_owned)
                .unwrap()
        };
        assert_eq!(
            version(root.join(APP_FOLDER).join("Cargo.toml")),
            version(root.join("Cargo.toml"))
        );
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
