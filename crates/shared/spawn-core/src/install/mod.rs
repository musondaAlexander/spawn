//! Self-install support (feature `install`): the control program and the
//! agent install themselves when run, so nobody has to type commands.
//! HUMAN-EYES PATH (AGENT.md §3.3): this code changes system settings.
//!
//! - **Elevation:** on Windows a setup started by double-click relaunches
//!   itself as administrator (one UAC prompt) and shows the elevated copy's
//!   progress in its own window. On Linux the setup must run as root.
//! - **Services:** Windows services (automatic start, restart on failure)
//!   or systemd units.
//! - **Permissions:** data directories readable only by the system and
//!   administrators (root); per-user files readable only by that user.
//! - **Integration:** firewall rule, machine PATH, Start menu shortcuts and
//!   an Apps & Features entry on Windows.
//!
//! No `unsafe`: Windows APIs are reached through `windows-service` and the
//! system's own tools (`icacls`, `netsh`, PowerShell), like `identity`.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

use crate::conf::Conf;

/// Install failures. Messages are written for the person running setup.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    /// A file operation failed.
    #[error("{what}: {source}")]
    Io {
        /// What was being done.
        what: String,
        /// The cause.
        source: io::Error,
    },
    /// A system tool failed.
    #[error("{what} failed: {detail}")]
    Command {
        /// What was being done.
        what: String,
        /// Its error output.
        detail: String,
    },
    /// The service manager refused an operation.
    #[error("service {name}: {detail}")]
    Service {
        /// Service name.
        name: String,
        /// The cause.
        detail: String,
    },
    /// Administrator (root) rights are needed.
    #[error("administrator rights are needed (on Linux, run it with sudo)")]
    NotElevated,
    /// The user declined the administrator prompt.
    #[error("the administrator prompt was declined, so nothing was installed")]
    Declined,
    /// An address this program must not open in a browser.
    #[error("refusing to open an address that is not https:// or on this computer")]
    UnsafeUrl,
    /// No supported service manager was found (Linux without systemd).
    #[error("systemd was not found; start it manually: {command}")]
    NoServiceManager {
        /// The command to run instead.
        command: String,
    },
}

/// Result of install operations.
pub type Result<T> = std::result::Result<T, InstallError>;

pub(crate) fn io_error(what: impl Into<String>) -> impl FnOnce(io::Error) -> InstallError {
    let what = what.into();
    move |source| InstallError::Io { what, source }
}

/// Runs a system tool, failing with its error output.
pub(crate) fn run(what: &str, command: &mut Command) -> Result<String> {
    let output = command.output().map_err(io_error(what.to_owned()))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let mut detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if detail.is_empty() {
            detail = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        }
        Err(InstallError::Command {
            what: what.to_owned(),
            detail: format!("{} ({})", detail, output.status),
        })
    }
}

/// Only secure addresses and this computer's own pages are opened, and
/// nothing that a system tool could read as a second argument.
pub(crate) fn safe_url(url: &str) -> Result<&str> {
    let allowed = url.starts_with("http://127.0.0.1:") || url.starts_with("https://");
    let plain = url
        .chars()
        .all(|c| c.is_ascii_graphic() && !matches!(c, '"' | '\'' | '`' | '<' | '>' | '\\'));
    if allowed && plain {
        Ok(url)
    } else {
        Err(InstallError::UnsafeUrl)
    }
}

/// A service to install.
#[derive(Debug, Clone)]
pub struct ServiceSpec {
    /// Service (unit) name.
    pub name: String,
    /// Name shown in the Services console.
    pub display_name: String,
    /// One-line description.
    pub description: String,
    /// The installed program.
    pub exe: PathBuf,
    /// Arguments, e.g. `["service"]`.
    pub args: Vec<String>,
}

/// State of an installed service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    /// Not installed.
    Missing,
    /// Installed and running.
    Running,
    /// Installed, not running.
    Stopped,
    /// Starting or stopping.
    Changing,
}

/// The person a setup runs for. After elevation the process may run as
/// another account, so the non-elevated setup records this and hands it on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invoker {
    /// User name.
    pub user: String,
    /// Windows security identifier (`S-1-5-21-…`), to grant file access.
    pub sid: Option<String>,
    /// Unix user and group ids (when run with sudo).
    pub ids: Option<(u32, u32)>,
    /// The user's Spawn settings directory.
    pub config_dir: PathBuf,
    /// Where to put files for the user (the Desktop on Windows).
    pub desktop: PathBuf,
    /// The user's home directory (`%USERPROFILE%`, `~`), where other
    /// programs keep their per-user settings (Claude Code's `.claude`).
    pub home: PathBuf,
}

impl Invoker {
    #[cfg(any(windows, test))]
    fn to_conf(&self) -> String {
        let ids = self
            .ids
            .map(|(u, g)| format!("{u}:{g}"))
            .unwrap_or_default();
        Conf::render(
            "Spawn setup request",
            &[
                ("user", &self.user),
                ("sid", self.sid.as_deref().unwrap_or_default()),
                ("ids", &ids),
                ("config_dir", &self.config_dir.display().to_string()),
                ("desktop_dir", &self.desktop.display().to_string()),
                ("home_dir", &self.home.display().to_string()),
            ],
        )
    }

    fn from_conf(conf: &Conf) -> Option<Self> {
        let ids = conf.get("ids").and_then(|ids| {
            let (u, g) = ids.split_once(':')?;
            Some((u.parse().ok()?, g.parse().ok()?))
        });
        Some(Self {
            user: conf.get("user")?.to_owned(),
            sid: conf.get("sid").map(str::to_owned),
            ids,
            config_dir: PathBuf::from(conf.get("config_dir")?),
            desktop: PathBuf::from(conf.get("desktop_dir")?),
            home: PathBuf::from(conf.get("home_dir")?),
        })
    }
}

/// Progress lines for the person running setup: printed, and appended to a
/// file the non-elevated setup window follows.
pub struct Progress {
    file: Option<File>,
}

impl Progress {
    /// Prints only.
    #[must_use]
    pub fn console() -> Self {
        Self { file: None }
    }

    /// Prints and appends to `path`.
    ///
    /// # Errors
    /// If the file cannot be opened.
    pub fn to_file(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(io_error("opening the progress file"))?;
        Ok(Self { file: Some(file) })
    }

    /// Reports one line.
    pub fn say(&mut self, line: impl AsRef<str>) {
        let line = line.as_ref();
        println!("{line}");
        if let Some(file) = &mut self.file {
            let _ = writeln!(file, "{line}");
            let _ = file.flush();
        }
    }
}

/// A request handed from the non-elevated setup to its elevated copy.
pub struct ElevatedRequest {
    /// Who the setup runs for.
    pub invoker: Invoker,
    /// Where to report progress.
    pub progress: PathBuf,
}

impl ElevatedRequest {
    /// Reads a request file written by [`run_elevated`].
    ///
    /// # Errors
    /// If the file is missing or malformed.
    pub fn read(path: &Path) -> Result<Self> {
        let malformed = || InstallError::Io {
            what: "reading the setup request".into(),
            source: io::Error::new(io::ErrorKind::InvalidData, "malformed"),
        };
        let conf = Conf::load(path)
            .map_err(|_| malformed())?
            .ok_or_else(malformed)?;
        Ok(Self {
            invoker: Invoker::from_conf(&conf).ok_or_else(malformed)?,
            progress: path.with_file_name("progress.log"),
        })
    }
}

/// Runs a setup action with administrator rights and returns the exit code:
/// directly when already elevated (or root); on Windows otherwise through
/// one UAC prompt, re-running this program with `args` and showing its
/// progress here. `elevated_request` is set in that elevated copy.
pub fn with_admin_rights(
    args: &[&str],
    elevated_request: Option<&Path>,
    work: impl FnOnce(&Invoker, &mut Progress) -> std::result::Result<(), String>,
) -> i32 {
    let finish = |result: std::result::Result<(), String>, progress: &mut Progress| match result {
        Ok(()) => 0,
        Err(err) => {
            progress.say(format!("\nSetup did not finish: {err}"));
            1
        }
    };
    if let Some(path) = elevated_request {
        let request = match ElevatedRequest::read(path) {
            Ok(request) => request,
            Err(err) => {
                eprintln!("{err}");
                return 2;
            }
        };
        let mut progress =
            Progress::to_file(&request.progress).unwrap_or_else(|_| Progress::console());
        return finish(work(&request.invoker, &mut progress), &mut progress);
    }
    let invoker = match current_invoker() {
        Ok(invoker) => invoker,
        Err(err) => {
            println!("{err}");
            return 1;
        }
    };
    if is_elevated() {
        let mut progress = Progress::console();
        return finish(work(&invoker, &mut progress), &mut progress);
    }
    if cfg!(windows) {
        println!("Administrator rights are needed: please approve the Windows prompt.\n");
    }
    let mut show = |text: &str| {
        print!("{text}");
        let _ = io::stdout().flush();
    };
    match run_elevated(args, &invoker, &mut show) {
        Ok(code) => code,
        Err(err) => {
            println!("{err}");
            1
        }
    }
}

/// Hands a file made for the user (e.g. a node setup) to them: on Unix it
/// is given to the user who ran sudo; Windows inherits the folder's access.
///
/// # Errors
/// I/O errors.
pub fn hand_over(invoker: &Invoker, path: &Path, executable: bool) -> Result<()> {
    set_executable(path, executable).map_err(io_error(format!("writing {}", path.display())))?;
    #[cfg(unix)]
    if let Some((uid, gid)) = invoker.ids {
        std::os::unix::fs::chown(path, Some(uid), Some(gid))
            .map_err(io_error(format!("writing {}", path.display())))?;
    }
    #[cfg(windows)]
    let _ = invoker;
    Ok(())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Writes `bytes` to `dest` through a temporary file, replacing `dest` in
/// place. Only a `dest` that is running (Windows locks it, but allows a
/// rename) is moved aside to `<dest>.old`; that copy, and one left by an
/// earlier install, is deleted as soon as nothing holds it.
///
/// # Errors
/// [`InstallError::Io`].
pub fn install_file(bytes: &[u8], dest: &Path, executable: bool) -> Result<()> {
    let what = format!("writing {}", dest.display());
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).map_err(io_error(what.clone()))?;
    }
    let tmp = with_suffix(dest, ".new");
    let old = with_suffix(dest, ".old");
    fs::write(&tmp, bytes).map_err(io_error(what.clone()))?;
    set_executable(&tmp, executable).map_err(io_error(what.clone()))?;
    if dest.exists() && fs::remove_file(dest).is_err() {
        let _ = fs::remove_file(&old);
        fs::rename(dest, &old).map_err(io_error(what.clone()))?;
    }
    fs::rename(&tmp, dest).map_err(io_error(what))?;
    let _ = fs::remove_file(&old);
    Ok(())
}

/// Deletes one of Spawn's own folders if it is empty, e.g. after an
/// uninstall removed what was in it. Only a folder named `Spawn` (any case)
/// is touched, so a shared parent such as `/etc` or
/// `/Library/Application Support` is never removed.
pub fn remove_spawn_dir_if_empty(dir: &Path) {
    if dir
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("spawn"))
    {
        // `remove_dir` refuses a folder that still has anything in it.
        let _ = fs::remove_dir(dir);
    }
}

/// Writes a small text file readable only by `invoker` (and the system),
/// e.g. the CLI settings with the admin token.
///
/// # Errors
/// [`InstallError`].
pub fn write_user_file(invoker: &Invoker, path: &Path, contents: &str) -> Result<()> {
    let what = format!("writing {}", path.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io_error(what.clone()))?;
        give_to_user(invoker, dir, true)?;
    }
    let _ = fs::remove_file(path);
    fs::write(path, contents).map_err(io_error(what))?;
    give_to_user(invoker, path, false)
}

/// Writes a file in the user's own space (another program's settings, in
/// their home directory), creating missing folders. Unlike
/// [`write_user_file`] it leaves access as the folder gives it, because the
/// folder is not Spawn's, and an existing file keeps its owner and mode.
/// With sudo, the folders and file it creates belong to the user.
///
/// # Errors
/// [`InstallError`].
pub fn write_in_home(invoker: &Invoker, path: &Path, contents: &str) -> Result<()> {
    let what = format!("writing {}", path.display());
    let mut created: Vec<PathBuf> = path
        .ancestors()
        .skip(1)
        .take_while(|dir| !dir.exists())
        .map(Path::to_path_buf)
        .collect();
    if !path.exists() {
        created.push(path.to_path_buf());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io_error(what.clone()))?;
    }
    fs::write(path, contents).map_err(io_error(what.clone()))?;
    #[cfg(unix)]
    if let Some((uid, gid)) = invoker.ids {
        for made in &created {
            std::os::unix::fs::chown(made, Some(uid), Some(gid)).map_err(io_error(what.clone()))?;
        }
    }
    #[cfg(windows)]
    let _ = (invoker, created);
    Ok(())
}

/// "Press Enter to close" for windows opened by a double-click.
pub fn pause() {
    print!("\nPress Enter to close this window.");
    let _ = io::stdout().flush();
    let _ = io::stdin().lock().read_line(&mut String::new());
}

/// Shows what is new in `path`; returns how many bytes were shown.
#[cfg(windows)]
pub(crate) fn follow(path: &Path, shown: usize, show: &mut dyn FnMut(&str)) -> usize {
    let Ok(text) = fs::read_to_string(path) else {
        return shown;
    };
    if text.len() > shown {
        show(&text[shown..]);
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invoker_round_trips_through_the_request_file() {
        let invoker = Invoker {
            user: "alex".into(),
            sid: Some("S-1-5-21-1-2-3-1001".into()),
            ids: Some((1000, 1000)),
            config_dir: PathBuf::from("C:/Users/alex/AppData/Roaming/Spawn"),
            desktop: PathBuf::from("C:/Users/alex/OneDrive/Desktop"),
            home: PathBuf::from("C:/Users/alex"),
        };
        let conf = Conf::parse(&invoker.to_conf(), "t").unwrap();
        assert_eq!(Invoker::from_conf(&conf), Some(invoker));
    }

    #[test]
    fn only_safe_addresses_are_opened() {
        for url in [
            "http://127.0.0.1:8444/login?code=ab12&x=1",
            "https://example.com/path?a=b&c=d",
        ] {
            assert_eq!(safe_url(url).unwrap(), url);
        }
        for url in [
            "",
            "http://example.com/",
            "http://127.0.0.1.example.com/",
            "http://localhost:8444/",
            "file:///C:/Windows/System32/calc.exe",
            "C:\\Windows\\System32\\calc.exe",
            "javascript:alert(1)",
            "https://example.com/ --flag",
            "https://example.com/\"x",
            "https://example.com/\nx",
        ] {
            assert!(
                matches!(safe_url(url), Err(InstallError::UnsafeUrl)),
                "{url:?}"
            );
            assert!(open_url(url).is_err(), "{url:?}");
        }
    }

    #[test]
    fn installed_files_replace_old_ones() {
        let dir = std::env::temp_dir().join(format!("spawn-install-{}", std::process::id()));
        let dest = dir.join("bin").join("tool");
        install_file(b"one", &dest, true).unwrap();
        install_file(b"two", &dest, true).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"two");
        // A copy left beside it by an earlier install is cleaned up too.
        fs::write(dir.join("bin").join("tool.old"), b"zero").unwrap();
        install_file(b"three", &dest, true).unwrap();
        let mut left: Vec<_> = fs::read_dir(dir.join("bin"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["tool"], "no .old or .new copies stay behind");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_empty_spawn_folders_are_removed() {
        let dir = std::env::temp_dir().join(format!("spawn-dirs-{}", std::process::id()));
        let spawn = dir.join("Spawn");
        let other = dir.join("etc");
        fs::create_dir_all(spawn.join("node")).unwrap();
        fs::create_dir_all(&other).unwrap();

        remove_spawn_dir_if_empty(&spawn);
        assert!(spawn.exists(), "a folder with something in it stays");
        fs::remove_dir(spawn.join("node")).unwrap();
        remove_spawn_dir_if_empty(&spawn);
        assert!(!spawn.exists(), "an empty Spawn folder goes");
        remove_spawn_dir_if_empty(&other);
        assert!(
            other.exists(),
            "folders that are not Spawn's are never touched"
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
