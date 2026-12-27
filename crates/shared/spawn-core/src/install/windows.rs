//! Windows: SCM services through `windows-service`; elevation, ACLs, the
//! firewall, PATH and Apps & Features through the system's own tools.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{OnceLock, mpsc},
    time::{Duration, Instant},
};

use windows_service::{
    define_windows_service, service,
    service::{
        ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
        ServiceErrorControl, ServiceExitCode, ServiceFailureActions, ServiceFailureResetPeriod,
        ServiceInfo, ServiceStartType, ServiceStatus, ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult},
    service_dispatcher,
    service_manager::{ServiceManager, ServiceManagerAccess},
};

use super::{
    InstallError, Invoker, Result, ServiceSpec, ServiceState, follow, io_error, run, safe_url,
};

const LOCAL_SYSTEM: &str = "*S-1-5-18";
const ADMINISTRATORS: &str = "*S-1-5-32-544";
/// `ERROR_CANCELLED`: the UAC prompt was declined.
const CANCELLED: i32 = 1223;

fn system32(tool: &str) -> PathBuf {
    std::env::var_os("SystemRoot")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join("System32")
        .join(tool)
}

/// Windows PowerShell (`powershell.exe`) by full path, so `PATH` cannot
/// substitute another program.
#[must_use]
pub fn powershell() -> PathBuf {
    system32(r"WindowsPowerShell\v1.0\powershell.exe")
}

/// Base64 of the UTF-16LE script, for `powershell -EncodedCommand`: no
/// quoting problems whatever paths and names contain.
pub(crate) fn encode_command(script: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> shift) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Keeps Windows from opening a console window for a tool this program runs,
/// unless the program has a console of its own to show it in.
pub(crate) fn without_console(command: &mut Command) -> &mut Command {
    use std::{io::IsTerminal, os::windows::process::CommandExt};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if std::io::stdout().is_terminal() {
        command
    } else {
        command.creation_flags(CREATE_NO_WINDOW)
    }
}

/// A PowerShell single-quoted string literal.
fn ps_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// Arguments for a quiet, scripted Windows PowerShell: plain-text output
/// (not CLIXML) and, with [`quiet`], no progress records.
const PS_ARGS: [&str; 6] = [
    "-NoProfile",
    "-NonInteractive",
    "-ExecutionPolicy",
    "Bypass",
    "-OutputFormat",
    "Text",
];

fn quiet(script: &str) -> String {
    format!(
        "$ProgressPreference = 'SilentlyContinue'
{script}"
    )
}

pub(crate) fn run_powershell(what: &str, script: &str) -> Result<String> {
    run(
        what,
        Command::new(powershell())
            .args(PS_ARGS)
            .arg("-EncodedCommand")
            .arg(encode_command(&quiet(script))),
    )
}

pub(crate) fn set_executable(_path: &Path, _executable: bool) -> std::io::Result<()> {
    Ok(())
}

/// Whether this process can install services (is elevated).
#[must_use]
pub fn is_elevated() -> bool {
    ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .is_ok()
}

/// The person running this (non-elevated) setup.
///
/// # Errors
/// If the user's identity cannot be read.
pub fn current_invoker() -> Result<Invoker> {
    // `"DOMAIN\user","S-1-5-21-…"`
    let line = run(
        "reading the current user",
        Command::new(system32("whoami.exe")).args(["/user", "/fo", "csv", "/nh"]),
    )?;
    let fields: Vec<&str> = line
        .trim()
        .split("\",\"")
        .map(|f| f.trim_matches('"'))
        .collect();
    let sid = fields
        .get(1)
        .filter(|s| s.starts_with("S-1-"))
        .map(|s| (*s).to_owned());
    let user = std::env::var("USERNAME").unwrap_or_else(|_| {
        fields
            .first()
            .and_then(|name| name.rsplit('\\').next())
            .unwrap_or("admin")
            .to_owned()
    });
    let desktop = run_powershell(
        "finding the Desktop",
        "[Environment]::GetFolderPath('Desktop')",
    )
    .map(|out| PathBuf::from(out.trim()))
    .ok()
    .filter(|path| !path.as_os_str().is_empty())
    .unwrap_or_else(|| {
        std::env::var_os("USERPROFILE")
            .map_or_else(|| PathBuf::from(r"C:\Users\Public"), PathBuf::from)
            .join("Desktop")
    });
    let home = std::env::var_os("USERPROFILE")
        .map_or_else(|| PathBuf::from(r"C:\Users").join(&user), PathBuf::from);
    Ok(Invoker {
        user,
        sid,
        ids: None,
        config_dir: crate::paths::client_config_dir(),
        desktop,
        home,
    })
}

/// Runs this program again as administrator (one UAC prompt) with `args`
/// plus `--elevated-request <file>`, and passes its progress to `show`.
/// Returns the elevated copy's exit code.
///
/// A program that is not installed is first copied to the user's temporary
/// folder: an elevated process cannot see the user's mapped network drives,
/// and the setup file may sit on one (or on a USB stick that is removed).
/// An installed one runs from where only administrators can change it.
///
/// # Errors
/// [`InstallError::Declined`] if the prompt is declined, or I/O errors.
pub fn run_elevated(args: &[&str], invoker: &Invoker, show: &mut dyn FnMut(&str)) -> Result<i32> {
    let exe = std::env::current_exe().map_err(io_error("finding this program"))?;
    let dir = std::env::temp_dir().join(format!("spawn-setup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(io_error("creating a temporary folder"))?;
    let request = dir.join("request.conf");
    let progress = dir.join("progress.log");
    let installed = [
        crate::paths::agent_install_dir(),
        crate::paths::control_install_dir(),
    ];
    let program = if exe
        .parent()
        .is_some_and(|dir| installed.iter().any(|i| i == dir))
    {
        exe
    } else {
        let copy = dir.join(
            exe.file_name()
                .map_or_else(|| "setup.exe".into(), std::ffi::OsStr::to_os_string),
        );
        std::fs::copy(&exe, &copy).map_err(io_error("copying the setup to a temporary folder"))?;
        copy
    };
    std::fs::write(&request, invoker.to_conf()).map_err(io_error("writing the setup request"))?;
    std::fs::write(&progress, "").map_err(io_error("creating the progress file"))?;

    let mut arguments: Vec<String> = args.iter().map(|a| format!("\"{a}\"")).collect();
    arguments.push("--elevated-request".into());
    arguments.push(format!("\"{}\"", request.display()));
    // Waits for the elevated setup only. `Start-Process -Wait` would also
    // wait for everything it starts, such as the uninstaller's script that
    // deletes the program folder once this program has exited: each would
    // wait for the other until the script gave up. Reading `Handle` first
    // keeps the exit code available after the process ends.
    let script = format!(
        "try {{ $p = Start-Process -FilePath {} -ArgumentList {} -Verb RunAs \
         -WindowStyle Hidden -PassThru -ErrorAction Stop; $null = $p.Handle; \
         $p.WaitForExit(); if ($null -eq $p.ExitCode) {{ exit 1 }}; exit $p.ExitCode }} \
         catch {{ if ($_.Exception.NativeErrorCode -eq {CANCELLED}) {{ exit {CANCELLED} }}; \
         Write-Output ('Could not start setup as administrator: ' + $_.Exception.Message); \
         exit 1 }}",
        ps_quote(&program.display().to_string()),
        ps_quote(&arguments.join(" ")),
    );
    let mut child = without_console(&mut Command::new(powershell()))
        .args(PS_ARGS)
        .arg("-EncodedCommand")
        .arg(encode_command(&quiet(&script)))
        .spawn()
        .map_err(io_error("starting the administrator prompt"))?;

    let mut shown = 0;
    let status = loop {
        shown = follow(&progress, shown, show);
        if let Some(status) = child.try_wait().map_err(io_error("waiting for setup"))? {
            break status;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    follow(&progress, shown, show);
    let _ = std::fs::remove_dir_all(&dir);
    match status.code() {
        Some(CANCELLED) => Err(InstallError::Declined),
        Some(code) => Ok(code),
        None => Ok(1),
    }
}

fn icacls(what: &str, path: &Path, args: &[&str]) -> Result<()> {
    run(
        what,
        Command::new(system32("icacls.exe")).arg(path).args(args),
    )
    .map(|_| ())
}

/// Restricts a directory to LocalSystem and Administrators (inherited by
/// everything created in it later).
///
/// # Errors
/// If `icacls` fails.
pub fn protect_dir(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path).map_err(io_error(format!("creating {}", path.display())))?;
    let what = format!("restricting access to {}", path.display());
    icacls(&what, path, &["/reset"])?;
    icacls(
        &what,
        path,
        &[
            "/inheritance:r",
            "/grant:r",
            &format!("{LOCAL_SYSTEM}:(OI)(CI)F"),
            &format!("{ADMINISTRATORS}:(OI)(CI)F"),
        ],
    )
}

/// Makes `path` readable only by `invoker` and LocalSystem.
pub(crate) fn give_to_user(invoker: &Invoker, path: &Path, is_dir: bool) -> Result<()> {
    let owner = invoker
        .sid
        .as_deref()
        .map_or_else(|| "*S-1-3-4".to_owned(), |sid| format!("*{sid}"));
    let inherit = if is_dir { "(OI)(CI)" } else { "" };
    let what = format!("restricting access to {}", path.display());
    icacls(&what, path, &["/reset"])?;
    icacls(
        &what,
        path,
        &[
            "/inheritance:r",
            "/grant:r",
            &format!("{owner}:{inherit}F"),
            &format!("{LOCAL_SYSTEM}:{inherit}F"),
        ],
    )
}

fn service_error(name: &str) -> impl Fn(windows_service::Error) -> InstallError + '_ {
    move |err| InstallError::Service {
        name: name.to_owned(),
        detail: err.to_string(),
    }
}

fn manager(access: ServiceManagerAccess) -> Result<ServiceManager> {
    ServiceManager::local_computer(None::<&str>, access).map_err(|_| InstallError::NotElevated)
}

/// Creates the service, or updates an existing one, to start automatically
/// as LocalSystem and restart after failures. Does not start it.
///
/// # Errors
/// [`InstallError::Service`].
pub fn install_service(spec: &ServiceSpec) -> Result<()> {
    let err = service_error(&spec.name);
    let manager = manager(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
    let info = ServiceInfo {
        name: OsString::from(&spec.name),
        display_name: OsString::from(&spec.display_name),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: spec.exe.clone(),
        launch_arguments: spec.args.iter().map(OsString::from).collect(),
        dependencies: Vec::new(),
        account_name: None,
        account_password: None,
    };
    let access = ServiceAccess::QUERY_STATUS
        | ServiceAccess::CHANGE_CONFIG
        | ServiceAccess::START
        | ServiceAccess::STOP;
    let service = match manager.open_service(&spec.name, access) {
        Ok(service) => {
            service.change_config(&info).map_err(&err)?;
            service
        }
        Err(_) => manager.create_service(&info, access).map_err(&err)?,
    };
    service.set_description(&spec.description).map_err(&err)?;
    let restart = ServiceAction {
        action_type: ServiceActionType::Restart,
        delay: Duration::from_secs(10),
    };
    service
        .update_failure_actions(ServiceFailureActions {
            reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(86_400)),
            reboot_msg: None,
            command: None,
            actions: Some(vec![restart.clone(), restart.clone(), restart]),
        })
        .map_err(&err)?;
    Ok(())
}

/// Starts the service.
///
/// # Errors
/// [`InstallError::Service`].
pub fn start_service(name: &str) -> Result<()> {
    let manager = manager(ServiceManagerAccess::CONNECT)?;
    let service = manager
        .open_service(name, ServiceAccess::START | ServiceAccess::QUERY_STATUS)
        .map_err(service_error(name))?;
    if service
        .query_status()
        .map_err(service_error(name))?
        .current_state
        == service::ServiceState::Running
    {
        return Ok(());
    }
    service.start::<&str>(&[]).map_err(service_error(name))
}

/// Stops the service and waits up to 30 s; succeeds if it is not installed.
///
/// # Errors
/// [`InstallError::Service`].
pub fn stop_service(name: &str) -> Result<()> {
    let manager = manager(ServiceManagerAccess::CONNECT)?;
    let Ok(service) = manager.open_service(name, ServiceAccess::STOP | ServiceAccess::QUERY_STATUS)
    else {
        return Ok(());
    };
    let status = service.query_status().map_err(service_error(name))?;
    if status.current_state == service::ServiceState::Stopped {
        return Ok(());
    }
    let _ = service.stop();
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if service
            .query_status()
            .map_err(service_error(name))?
            .current_state
            == service::ServiceState::Stopped
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(InstallError::Service {
        name: name.to_owned(),
        detail: "did not stop within 30 seconds".into(),
    })
}

/// Stops and deletes the service; succeeds if it is not installed.
///
/// # Errors
/// [`InstallError::Service`].
pub fn remove_service(name: &str) -> Result<()> {
    stop_service(name)?;
    let manager = manager(ServiceManagerAccess::CONNECT)?;
    match manager.open_service(name, ServiceAccess::DELETE) {
        Ok(service) => service.delete().map_err(service_error(name)),
        Err(_) => Ok(()),
    }
}

/// The service's state (no administrator rights needed).
#[must_use]
pub fn service_state(name: &str) -> ServiceState {
    let Ok(manager) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
    else {
        return ServiceState::Missing;
    };
    let Ok(service) = manager.open_service(name, ServiceAccess::QUERY_STATUS) else {
        return ServiceState::Missing;
    };
    match service.query_status().map(|status| status.current_state) {
        Ok(service::ServiceState::Running) => ServiceState::Running,
        Ok(service::ServiceState::Stopped) => ServiceState::Stopped,
        Ok(_) => ServiceState::Changing,
        Err(_) => ServiceState::Missing,
    }
}

/// Allows inbound UDP to `exe` on `port` (replacing a rule of the same name).
///
/// # Errors
/// If `netsh` fails.
pub fn allow_inbound_udp(rule: &str, exe: &Path, port: u16) -> Result<()> {
    remove_firewall_rule(rule);
    run(
        "adding the firewall rule",
        Command::new(system32("netsh.exe")).args([
            "advfirewall",
            "firewall",
            "add",
            "rule",
            &format!("name={rule}"),
            "dir=in",
            "action=allow",
            "protocol=UDP",
            &format!("localport={port}"),
            &format!("program={}", exe.display()),
            "enable=yes",
            "profile=any",
        ]),
    )
    .map(|_| ())
}

/// Removes a firewall rule by name (no error if absent).
pub fn remove_firewall_rule(rule: &str) {
    let _ = run(
        "removing the firewall rule",
        Command::new(system32("netsh.exe")).args([
            "advfirewall",
            "firewall",
            "delete",
            "rule",
            &format!("name={rule}"),
        ]),
    );
}

const ENVIRONMENT_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

/// Adds `dir` to the machine PATH (keeping the value's type and any
/// `%VARIABLES%` in it) and tells running programs about the change.
///
/// # Errors
/// If PowerShell fails.
pub fn add_to_path(dir: &Path) -> Result<()> {
    edit_path(dir, true)
}

/// Removes `dir` from the machine PATH.
///
/// # Errors
/// If PowerShell fails.
pub fn remove_from_path(dir: &Path) -> Result<()> {
    edit_path(dir, false)
}

fn edit_path(dir: &Path, add: bool) -> Result<()> {
    let dir = ps_quote(&dir.display().to_string());
    let change = if add {
        "if (-not $has) { $k.SetValue('Path', ($p.TrimEnd(';') + ';' + $d), $kind) }"
    } else {
        "if ($has) { $k.SetValue('Path', (($p -split ';' | Where-Object { $_.TrimEnd('\\') -ine $d.TrimEnd('\\') }) -join ';'), $kind) }"
    };
    let script = format!(
        "$d = {dir}; \
         $k = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey({key}, $true); \
         $p = [string]$k.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames); \
         $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString; \
         $has = [bool]($p -split ';' | Where-Object {{ $_.TrimEnd('\\') -ieq $d.TrimEnd('\\') }}); \
         {change}; $k.Close(); \
         [Environment]::SetEnvironmentVariable('SPAWN_PATH_UPDATED', $null, 'Machine')",
        key = ps_quote(ENVIRONMENT_KEY),
    );
    run_powershell("updating PATH", &script).map(|_| ())
}

/// An Apps & Features entry, so the program can be removed from Settings.
#[derive(Debug, Clone)]
pub struct UninstallEntry {
    /// Registry key name.
    pub key: String,
    /// Name shown in Apps & Features.
    pub display_name: String,
    /// Version shown.
    pub version: String,
    /// The installed program (used for the icon and the uninstall command).
    pub exe: PathBuf,
    /// Arguments that uninstall it.
    pub uninstall_args: String,
}

const UNINSTALL_ROOT: &str = r"HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";

/// Adds or updates the Apps & Features entry.
///
/// # Errors
/// If PowerShell fails.
pub fn register_uninstall(entry: &UninstallEntry) -> Result<()> {
    let key = format!("{UNINSTALL_ROOT}\\{}", entry.key);
    let exe = entry.exe.display().to_string();
    let location = entry
        .exe
        .parent()
        .map(|dir| dir.display().to_string())
        .unwrap_or_default();
    let script = format!(
        "$k = {key}; New-Item -Path $k -Force | Out-Null; \
         Set-ItemProperty -Path $k -Name DisplayName -Value {name}; \
         Set-ItemProperty -Path $k -Name DisplayVersion -Value {version}; \
         Set-ItemProperty -Path $k -Name Publisher -Value 'Spawn'; \
         Set-ItemProperty -Path $k -Name DisplayIcon -Value {icon}; \
         Set-ItemProperty -Path $k -Name InstallLocation -Value {location}; \
         Set-ItemProperty -Path $k -Name UninstallString -Value {uninstall}; \
         Set-ItemProperty -Path $k -Name NoModify -Value 1 -Type DWord; \
         Set-ItemProperty -Path $k -Name NoRepair -Value 1 -Type DWord",
        key = ps_quote(&key),
        name = ps_quote(&entry.display_name),
        version = ps_quote(&entry.version),
        icon = ps_quote(&exe),
        location = ps_quote(&location),
        uninstall = ps_quote(&format!("\"{exe}\" {}", entry.uninstall_args)),
    );
    run_powershell("registering in Apps & Features", &script).map(|_| ())
}

/// Removes the Apps & Features entry (no error if absent).
pub fn unregister_uninstall(key: &str) {
    let path = format!("{UNINSTALL_ROOT}\\{key}");
    let _ = run_powershell(
        "removing the Apps & Features entry",
        &format!(
            "Remove-Item -Path {} -Recurse -Force -ErrorAction SilentlyContinue",
            ps_quote(&path)
        ),
    );
}

/// Where the all-users Start menu keeps the shortcut called `name`.
fn start_menu_shortcut(name: &str) -> PathBuf {
    std::env::var_os("ProgramData")
        .map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from)
        .join(r"Microsoft\Windows\Start Menu\Programs")
        .join(format!("{name}.lnk"))
}

fn write_shortcut(link: &Path, exe: &Path, args: &str, description: &str) -> Result<()> {
    let folder = exe
        .parent()
        .map(|dir| dir.display().to_string())
        .unwrap_or_default();
    let exe = exe.display().to_string();
    let script = format!(
        "$ErrorActionPreference = 'Stop'; \
         $s = (New-Object -ComObject WScript.Shell).CreateShortcut({link}); \
         $s.TargetPath = {exe}; $s.Arguments = {args}; $s.WorkingDirectory = {folder}; \
         $s.IconLocation = {icon}; $s.Description = {description}; $s.Save()",
        link = ps_quote(&link.display().to_string()),
        icon = ps_quote(&format!("{exe},0")),
        exe = ps_quote(&exe),
        args = ps_quote(args),
        folder = ps_quote(&folder),
        description = ps_quote(description),
    );
    run_powershell("adding the Start menu shortcut", &script).map(|_| ())
}

/// Adds (or replaces) an all-users Start menu shortcut that runs `exe` with
/// `args`. Needs administrator rights.
///
/// # Errors
/// If PowerShell fails.
pub fn add_start_menu_shortcut(
    name: &str,
    exe: &Path,
    args: &str,
    description: &str,
) -> Result<()> {
    write_shortcut(&start_menu_shortcut(name), exe, args, description)
}

/// Removes an all-users Start menu shortcut (no error if absent).
pub fn remove_start_menu_shortcut(name: &str) {
    let _ = std::fs::remove_file(start_menu_shortcut(name));
}

/// Where programs that start with every sign-in are listed, for all users.
const RUN_KEY: &str = r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run";

/// Starts `exe` with `args` whenever someone signs in to this computer.
///
/// # Errors
/// If `reg` fails.
pub fn add_autostart(name: &str, exe: &Path, args: &str) -> Result<()> {
    let command = format!("\"{}\" {args}", exe.display());
    run(
        "adding a program to start at sign-in",
        Command::new(system32("reg.exe"))
            .args(["add", RUN_KEY, "/v", name, "/t", "REG_SZ", "/d"])
            .arg(command)
            .arg("/f"),
    )
    .map(|_| ())
}

/// Undoes [`add_autostart`] (no error if absent).
pub fn remove_autostart(name: &str) {
    let _ = run(
        "removing a program from sign-in",
        Command::new(system32("reg.exe")).args(["delete", RUN_KEY, "/v", name, "/f"]),
    );
}

/// Ends every running copy of a program of ours, for all users.
pub fn end_program(exe: &Path) {
    if let Some(name) = exe.file_name() {
        let _ = run(
            "closing a program",
            Command::new(system32("taskkill.exe"))
                .args(["/f", "/im"])
                .arg(name),
        );
    }
}

/// Opens `url` in the current user's default browser. No shell is involved,
/// so `&` and `?` in it mean nothing special.
///
/// # Errors
/// [`InstallError::UnsafeUrl`] for anything but `https://` and this
/// computer's own pages, or if Windows cannot open it.
pub fn open_url(url: &str) -> Result<()> {
    let url = safe_url(url)?;
    // No pipes: the browser could inherit them and keep this waiting.
    let status = Command::new(system32("rundll32.exe"))
        .arg("url.dll,FileProtocolHandler")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(io_error("opening the browser"))?;
    if status.success() {
        Ok(())
    } else {
        Err(InstallError::Command {
            what: "opening the browser".to_owned(),
            detail: status.to_string(),
        })
    }
}

/// Deletes `dir` once no program in it is running any more (a running
/// program cannot delete its own file on Windows): a small script retries
/// for two minutes, then deletes itself. It runs with no window and no
/// output, so nothing it prints (such as cmd's "The batch file cannot be
/// found." after the script deletes itself) reaches the setup window.
pub fn remove_dir_later(dir: &Path) {
    use std::os::windows::process::CommandExt;
    /// `CREATE_NO_WINDOW`: no console window for the script.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let script = std::env::temp_dir().join(format!("spawn-remove-{}.cmd", std::process::id()));
    let body = format!(
        "@echo off
         for /l %%i in (1,1,120) do (
           rmdir /s /q \"{dir}\" 2>nul
           if not exist \"{dir}\" goto done
           ping -n 2 127.0.0.1 >nul
         )
         :done
         del \"%~f0\"
",
        dir = dir.display()
    );
    if std::fs::write(&script, body).is_ok() {
        let _ = Command::new(system32("cmd.exe"))
            .arg("/d")
            .arg("/c")
            .arg(&script)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

/// Signals the service body that Windows asked it to stop.
pub struct Shutdown(mpsc::Receiver<()>);

impl Shutdown {
    /// Blocks until the service is asked to stop.
    pub fn wait(self) {
        let _ = self.0.recv();
    }
}

type Body = Box<dyn Fn(Shutdown) -> u32 + Send + Sync>;
static SERVICE: OnceLock<(String, Body)> = OnceLock::new();

define_windows_service!(ffi_service_main, service_main);

fn service_main(_arguments: Vec<OsString>) {
    let Some((name, body)) = SERVICE.get() else {
        return;
    };
    let (tx, rx) = mpsc::channel();
    let handler = move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = tx.send(());
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let Ok(handle) = service_control_handler::register(name, handler) else {
        return;
    };
    let status = |state, accept, exit_code| ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accept,
        exit_code,
        checkpoint: 0,
        wait_hint: Duration::from_secs(10),
        process_id: None,
    };
    let _ = handle.set_service_status(status(
        service::ServiceState::Running,
        ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
        ServiceExitCode::NO_ERROR,
    ));
    let code = body(Shutdown(rx));
    let exit_code = if code == 0 {
        ServiceExitCode::NO_ERROR
    } else {
        ServiceExitCode::ServiceSpecific(code)
    };
    let _ = handle.set_service_status(status(
        service::ServiceState::Stopped,
        ServiceControlAccept::empty(),
        exit_code,
    ));
}

/// Runs `body` as the Windows service `name` (call from the program's
/// `service` mode). `body` returns the exit code when [`Shutdown`] fires
/// or the work ends.
///
/// # Errors
/// If not started by the service manager.
pub fn run_service(
    name: &str,
    body: impl Fn(Shutdown) -> u32 + Send + Sync + 'static,
) -> Result<()> {
    let _ = SERVICE.set((name.to_owned(), Box::new(body)));
    service_dispatcher::start(name, ffi_service_main).map_err(|err| InstallError::Service {
        name: name.to_owned(),
        detail: format!("not started by the Windows service manager ({err})"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_commands_are_utf16_base64() {
        // "ab" in UTF-16LE is 61 00 62 00.
        assert_eq!(encode_command("ab"), "YQBiAA==");
        assert_eq!(encode_command(""), "");
        assert_eq!(ps_quote("O'Brien"), "'O''Brien'");
    }

    #[test]
    fn folders_are_removed_later_without_a_window() {
        let dir = std::env::temp_dir().join(format!("spawn-later-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        std::fs::write(dir.join("inner").join("file"), b"x").unwrap();
        remove_dir_later(&dir);
        let deadline = Instant::now() + Duration::from_secs(20);
        while dir.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!dir.exists(), "the folder is deleted in the background");
    }

    #[test]
    fn shortcuts_are_written_whatever_the_names_contain() {
        let dir = std::env::temp_dir().join(format!("spawn-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("O'Brien's code.lnk");
        let exe = system32("whoami.exe");
        write_shortcut(&link, &exe, "code --pause", "Shows this computer's code").unwrap();
        let read = run_powershell(
            "test",
            &format!(
                "$s = (New-Object -ComObject WScript.Shell).CreateShortcut({}); \
                 Write-Output ($s.TargetPath + '|' + $s.Arguments + '|' + $s.Description)",
                ps_quote(&link.display().to_string())
            ),
        )
        .unwrap();
        assert_eq!(
            read.trim().to_lowercase(),
            format!(
                "{}|code --pause|shows this computer's code",
                exe.display().to_string().to_lowercase()
            )
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(start_menu_shortcut("X").ends_with(r"Start Menu\Programs\X.lnk"));
        remove_start_menu_shortcut("Spawn no such shortcut");
    }

    #[test]
    fn powershell_runs_encoded_scripts() {
        let out = run_powershell("test", "Write-Output ('a' + 'b')").unwrap();
        assert_eq!(out.trim(), "ab");
    }

    #[test]
    fn the_current_user_is_known_without_elevation() {
        let invoker = current_invoker().unwrap();
        assert!(
            invoker
                .sid
                .as_deref()
                .is_some_and(|sid| sid.starts_with("S-1-5-"))
        );
        assert!(!invoker.user.is_empty());
        assert_eq!(
            service_state("spawn-no-such-service"),
            ServiceState::Missing
        );
    }
}
