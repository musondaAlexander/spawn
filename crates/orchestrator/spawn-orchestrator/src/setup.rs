//! Spawn Control installs itself: running the setup file (double-click on
//! Windows, `sudo` on Linux) does everything below, with no commands to
//! type. HUMAN-EYES PATH (AGENT.md §3.3): it changes system settings and
//! creates the owner's admin token.
//!
//! 1. Copies the program to Program Files (`/usr/local/bin`), keeping the
//!    agent programs appended to it for node setup files.
//! 2. Creates the data directory, readable only by the system and
//!    administrators, with `control.conf`, the control key and the database.
//! 3. Issues an admin token for the person installing, saved in their
//!    `client.conf` (readable only by them), so `spawn` commands just work.
//! 4. Registers and starts the service (automatic start, restart on failure),
//!    opens the node port in the firewall, adds the program to PATH and to
//!    Apps & Features.
//! 5. Waits for the service and writes node setup files to the Desktop.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow};
use spawn_api::node::EnrollTokenCreated;
use spawn_cli::Settings;
use spawn_core::{
    bundle::Bundle,
    conf::Conf,
    install::{self, Invoker, Progress, ServiceSpec, ServiceState},
    join::{self, JoinCode},
    paths,
};
use spawn_orch_kernel::{Db, EventBus, SystemClock};
use spawn_orch_registry::{IssueApiToken, Registry, Role, Scope};

use crate::{
    migrations,
    server::{CONTROL_CONF, DEFAULT_LISTEN, DEFAULT_QUIC_LISTEN, ServeConfig, load_identity},
};

/// Agent programs a full build carries, and the setup file made from each.
pub const AGENT_ENTRIES: [(&str, &str); 2] = [
    ("agent-windows-x86_64", "Spawn Node Setup.exe"),
    ("agent-linux-x86_64", "spawn-node-setup-linux-x86_64"),
];
/// Node setup files work for 30 days…
pub const NODE_SETUP_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
/// …for up to this many machines.
pub const NODE_SETUP_USES: u32 = 100;
/// The installer's admin token lasts a year; running setup again renews it.
const ADMIN_TOKEN_TTL: Duration = Duration::from_secs(365 * 24 * 3600);
const FIREWALL_RULE: &str = "Spawn Control (nodes)";
#[cfg(windows)]
const UNINSTALL_KEY: &str = "Spawn";
const CLIENT_CONF: &str = "client.conf";
/// The bundle entry `cargo xtask dist` stamps each setup file with: when it
/// was built (`unix`, seconds since 1970 UTC) and from which `commit`.
pub const BUILD_ENTRY: &str = "build";

/// Which build a program is, from its [`BUILD_ENTRY`] stamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    /// Build time, seconds since 1970 (UTC).
    pub unix: i64,
    /// The commit it was built from (`unknown` if git was not available).
    pub commit: String,
}

impl Build {
    /// The stamp in a program's bytes, if it has one.
    #[must_use]
    pub fn of(program: &[u8]) -> Option<Self> {
        let bundle = Bundle::parse(program).ok()?;
        let text = std::str::from_utf8(bundle.get(BUILD_ENTRY)?).ok()?;
        let conf = Conf::parse(text, BUILD_ENTRY).ok()?;
        Some(Self {
            unix: conf.get("unix")?.parse().ok()?,
            commit: conf.get("commit").unwrap_or("unknown").to_owned(),
        })
    }
}

impl std::fmt::Display for Build {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "built {} from {}",
            spawn_core::time::format_utc(self.unix),
            self.commit
        )
    }
}

/// What running the control setup with no arguments (a double-click) does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupAction {
    /// Spawn Control is not installed here: install it.
    Install,
    /// This setup is a newer build than the installed program, or that
    /// program is missing or has no stamp: update it.
    Update,
    /// This setup is the build already installed: nothing to do.
    Current,
    /// This setup is older than the installed build: change nothing, since
    /// an older program cannot open a database a newer one has migrated.
    Older,
    /// This program has no build stamp (it was not made by
    /// `cargo xtask dist`): leave the installed one alone.
    Unstamped,
}

/// Decides what a double-click does on a machine where Spawn Control is
/// installed, from the installed program (`None` if it cannot be read)
/// and this one.
#[must_use]
pub fn setup_action(installed: Option<&[u8]>, this: &[u8]) -> SetupAction {
    if installed == Some(this) {
        return SetupAction::Current;
    }
    let Some(new) = Build::of(this) else {
        return SetupAction::Unstamped;
    };
    match installed.and_then(Build::of) {
        Some(old) if new.unix < old.unix => SetupAction::Older,
        Some(old) if new.unix == old.unix => SetupAction::Current,
        _ => SetupAction::Update,
    }
}

/// A double-click's decision, with both builds for the message.
#[derive(Debug, Clone)]
pub struct DoubleClick {
    /// What to do.
    pub action: SetupAction,
    /// This program's build, if stamped.
    pub this: Option<Build>,
    /// The installed program's build, if installed and stamped.
    pub installed: Option<Build>,
}

/// [`setup_action`] for this machine and this program.
///
/// # Errors
/// If this program cannot be read.
pub fn double_click() -> anyhow::Result<DoubleClick> {
    let source = std::env::current_exe().context("finding this program")?;
    let this = fs::read(&source).context("reading this program")?;
    let installed = fs::read(paths::control_exe()).ok();
    let action = if is_installed() {
        setup_action(installed.as_deref(), &this)
    } else {
        SetupAction::Install
    };
    Ok(DoubleClick {
        action,
        this: Build::of(&this),
        installed: installed.as_deref().and_then(Build::of),
    })
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Writes one node setup file per agent program in `bundle`, each carrying
/// the join code from `created`.
///
/// # Errors
/// If the response has no join information, the build carries no agent
/// programs, or a file cannot be written.
pub fn write_node_setups(
    bundle: &Bundle,
    created: &EnrollTokenCreated,
    dir: &Path,
    invoker: Option<&Invoker>,
) -> anyhow::Result<Vec<PathBuf>> {
    let info = created
        .join
        .as_ref()
        .ok_or_else(|| anyhow!("the control service did not report how nodes reach it"))?;
    let key = join::parse_key(&info.key)
        .ok_or_else(|| anyhow!("the control service reported an invalid key"))?;
    let code = JoinCode {
        key,
        relay: info.relay.clone(),
        addresses: info.addresses.clone(),
        token: created.token.clone(),
    }
    .encode();
    let mut written = Vec::new();
    for (entry, file) in AGENT_ENTRIES {
        let Some(agent) = bundle.get(entry) else {
            continue;
        };
        let setup = Bundle::assemble(agent, &[(join::BUNDLE_ENTRY, code.as_bytes())]);
        let path = dir.join(file);
        install::install_file(&setup, &path, true)?;
        if let Some(invoker) = invoker {
            install::hand_over(invoker, &path, true)?;
        }
        written.push(path);
    }
    if written.is_empty() {
        return Err(anyhow!(
            "this build of spawn carries no agent programs; use the release build \
             (`cargo xtask dist`)"
        ));
    }
    Ok(written)
}

/// Creates an installer token through the API and writes node setup files.
///
/// # Errors
/// API or file errors.
pub fn make_node_setups(
    settings: &Settings,
    dir: &Path,
    ttl: Duration,
    uses: u32,
    invoker: Option<&Invoker>,
) -> anyhow::Result<(Vec<PathBuf>, EnrollTokenCreated)> {
    let bundle = Bundle::read_own().context("reading this program")?;
    if AGENT_ENTRIES
        .iter()
        .all(|(entry, _)| bundle.get(entry).is_none())
    {
        return Err(anyhow!(
            "this build of spawn carries no agent programs; use the release build \
             (`cargo xtask dist`)"
        ));
    }
    let api = settings
        .connect()
        .map_err(|err| anyhow!(err.error.message))?;
    let created = spawn_cli::create_installer_token(&api, ttl, uses)
        .map_err(|err| anyhow!(err.error.message))?;
    let files = write_node_setups(&bundle, &created, dir, invoker)?;
    Ok((files, created))
}

/// Issues the installer's admin token (revoking the one a previous install
/// made) and returns `(token, token_id)`.
async fn admin_token(
    data_dir: &Path,
    user: &str,
    previous: Option<String>,
) -> anyhow::Result<(String, String)> {
    let db = Db::open(&data_dir.join("spawn.db")).await?;
    db.migrate(migrations())
        .await
        .context("migrating the database")?;
    let registry = Registry::new(db.clone(), Arc::new(SystemClock), EventBus::new());
    if let Some(previous) = previous {
        let _ = registry
            .revoke_api_token(&previous, "replaced by a new install")
            .await;
    }
    let issued = registry
        .issue_api_token(IssueApiToken {
            user: user.to_owned(),
            role: Role::Admin,
            scopes: Some(Scope::ALL.to_vec()),
            ttl: Some(ADMIN_TOKEN_TTL),
        })
        .await
        .map_err(|err| anyhow!("creating the admin token: {err}"))?;
    db.close().await;
    Ok((issued.secret.expose().to_owned(), issued.token_id))
}

fn wait_until_ready(settings: &Settings, timeout: Duration) -> anyhow::Result<()> {
    let api = settings
        .connect()
        .map_err(|err| anyhow!(err.error.message))?;
    let deadline = Instant::now() + timeout;
    loop {
        match api.get::<spawn_api::node::WhoAmI>("/whoami") {
            Ok(_) => return Ok(()),
            Err(err) if Instant::now() >= deadline => {
                return Err(anyhow!(
                    "the service did not answer within {} s: {}",
                    timeout.as_secs(),
                    err.error.message
                ));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

/// Installs (or updates) Spawn Control. Needs administrator rights.
///
/// # Errors
/// Any step that fails, described for the person running setup.
pub fn install(invoker: &Invoker, progress: &mut Progress) -> anyhow::Result<()> {
    let source = std::env::current_exe().context("finding this program")?;
    let program = paths::control_exe();
    let data_dir = paths::control_data_dir();
    let bytes = fs::read(&source).context("reading this program")?;
    progress.say(format!(
        "{} Spawn Control {}{}…",
        if is_installed() {
            "Updating"
        } else {
            "Installing"
        },
        env!("CARGO_PKG_VERSION"),
        Build::of(&bytes)
            .map(|build| format!(" ({build})"))
            .unwrap_or_default()
    ));

    install::stop_service(paths::CONTROL_SERVICE)?;
    if !same_file(&source, &program) {
        install::install_file(&bytes, &program, true)?;
    }
    progress.say(format!("  program        {}", program.display()));

    install::protect_dir(&data_dir)?;
    let conf_path = data_dir.join(CONTROL_CONF);
    if !conf_path.exists() {
        let text = Conf::render(
            "Spawn Control settings. Restart the Spawn service after changes.\n\
             listen: HTTPS API (this machine only by default; 0.0.0.0:8443 lets\n\
             technicians reach it). quic_listen: the UDP port for direct node connections.\n\
             relay: default (public relays, so nodes on any network reach this machine),\n\
             disabled (same network only), or your own relay URL(s), https://...\n\
             advertise: direct address hints given to nodes, e.g. 192.168.1.10:4433\n\
             (empty: detected automatically). Make new node setup files after changes.",
            &[
                ("listen", DEFAULT_LISTEN),
                ("quic_listen", DEFAULT_QUIC_LISTEN),
                ("relay", "default"),
                ("advertise", ""),
            ],
        );
        fs::write(&conf_path, text).context("writing control.conf")?;
    }
    let config = ServeConfig::resolve(Some(data_dir.clone()), None, None, Vec::new(), None)?;
    let (identity, _) = load_identity(&data_dir)?;
    progress.say(format!("  data           {}", data_dir.display()));
    progress.say(format!("  fingerprint    {}", identity.fingerprint()));

    let client_conf = invoker.config_dir.join(CLIENT_CONF);
    let previous = Conf::load(&client_conf)
        .ok()
        .flatten()
        .and_then(|conf| conf.get("token_id").map(str::to_owned));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting the runtime")?;
    let (token, token_id) = runtime.block_on(admin_token(&data_dir, &invoker.user, previous))?;
    drop(runtime);
    let settings = Settings {
        url: config.local_url(),
        fingerprint: identity.fingerprint(),
        token,
    };
    install::write_user_file(
        invoker,
        &client_conf,
        &Conf::render(
            "Spawn CLI settings for this user, written by Spawn Control setup.\n\
             The token is an admin credential: keep this file private.",
            &[
                ("url", &settings.url),
                ("fingerprint", &settings.fingerprint.to_string()),
                ("token", &settings.token),
                ("token_id", &token_id),
            ],
        ),
    )?;
    progress.say(format!(
        "  admin token    for {} (saved in {})",
        invoker.user,
        client_conf.display()
    ));

    install::install_service(&ServiceSpec {
        name: paths::CONTROL_SERVICE.to_owned(),
        display_name: "Spawn Control".to_owned(),
        description: "Spawn control service: keeps track of your machines and lets you \
                      run commands on them."
            .to_owned(),
        exe: program.clone(),
        args: vec!["service".to_owned()],
    })?;
    install::start_service(paths::CONTROL_SERVICE)?;
    // Helpful but not essential: report a failure and carry on.
    let port = config.quic_listen.port();
    if let Err(err) = install::allow_inbound_udp(FIREWALL_RULE, &program, port) {
        progress.say(format!(
            "  warning        firewall rule not added ({err}); allow UDP {port} for nodes"
        ));
    }
    if let Err(err) = install::add_to_path(&paths::control_install_dir()) {
        progress.say(format!(
            "  warning        not added to PATH ({err}); use {}",
            program.display()
        ));
    }
    #[cfg(windows)]
    if let Err(err) = install::register_uninstall(&install::UninstallEntry {
        key: UNINSTALL_KEY.to_owned(),
        display_name: "Spawn Control".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        exe: program.clone(),
        uninstall_args: "uninstall --pause".to_owned(),
    }) {
        progress.say(format!(
            "  warning        not added to Apps & Features ({err}); remove with `spawn uninstall`"
        ));
    }
    progress.say(format!(
        "  service        {} (starts with the computer)",
        paths::CONTROL_SERVICE
    ));

    wait_until_ready(&settings, Duration::from_secs(45))?;
    let connect = format!("  nodes connect  by key, relays {}", config.relays);

    match make_node_setups(
        &settings,
        &invoker.desktop,
        NODE_SETUP_TTL,
        NODE_SETUP_USES,
        Some(invoker),
    ) {
        Ok((files, created)) => {
            // The addresses the running service detected and gives nodes.
            let addresses = created
                .join
                .map(|join| join.addresses.join(" or "))
                .unwrap_or_default();
            if addresses.is_empty() {
                progress.say(connect);
            } else {
                progress.say(format!("{connect} (on the same network also {addresses})"));
            }
            progress.say("\nNode setup files (valid 30 days, up to 100 machines):");
            for file in files {
                progress.say(format!("  {}", file.display()));
            }
            progress.say(
                "\nCopy the setup file to each machine you want to control and run it\n\
                 (double-click on Windows; `sudo` on Linux). Each machine then waits for\n\
                 your approval: `spawn node pending`, then `spawn node approve`.\n\
                 Make new setup files any time with `spawn node-installer`.",
            );
        }
        Err(err) => {
            progress.say(connect);
            progress.say(format!(
                "\nSpawn Control is running, but no node setup files were made: {err:#}"
            ));
        }
    }
    progress.say("\nSpawn Control is installed and running.");
    Ok(())
}

/// Removes Spawn Control. Keeps the data (key, database) unless `purge`.
///
/// # Errors
/// If the service cannot be removed.
pub fn uninstall(invoker: &Invoker, progress: &mut Progress, purge: bool) -> anyhow::Result<()> {
    progress.say("Removing Spawn Control…");
    install::remove_service(paths::CONTROL_SERVICE)?;
    install::remove_firewall_rule(FIREWALL_RULE);
    install::remove_from_path(&paths::control_install_dir())?;
    #[cfg(windows)]
    install::unregister_uninstall(UNINSTALL_KEY);
    let _ = fs::remove_file(invoker.config_dir.join(CLIENT_CONF));
    install::remove_spawn_dir_if_empty(&invoker.config_dir);
    // The node setup files setup left on the Desktop carry an enrolment
    // code for this machine: they go with it (also any `.old` copies an
    // earlier version left).
    let mut setups = 0;
    for (_, file) in AGENT_ENTRIES {
        for name in [file.to_owned(), format!("{file}.old")] {
            if fs::remove_file(invoker.desktop.join(name)).is_ok() {
                setups += 1;
            }
        }
    }
    if setups > 0 {
        progress.say(format!(
            "  removed        node setup files from {}",
            invoker.desktop.display()
        ));
    }
    let data_dir = paths::control_data_dir();
    if purge {
        fs::remove_dir_all(&data_dir)
            .or_else(|err| match err.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(err),
            })
            .context("removing the data")?;
        if let Some(parent) = data_dir.parent() {
            // Kept when a node's data is still in it.
            install::remove_spawn_dir_if_empty(parent);
        }
        progress.say(format!("  removed data   {}", data_dir.display()));
    } else {
        progress.say(format!(
            "  kept data      {} (key and database; delete it to start fresh)",
            data_dir.display()
        ));
    }
    if cfg!(windows) {
        install::remove_dir_later(&paths::control_install_dir());
    } else {
        let _ = fs::remove_file(paths::control_exe());
    }
    progress.say("Spawn Control has been removed.");
    Ok(())
}

/// A short status report for people.
#[must_use]
pub fn status() -> String {
    let state = match install::service_state(paths::CONTROL_SERVICE) {
        ServiceState::Missing => "not installed",
        ServiceState::Running => "running",
        ServiceState::Stopped => "stopped",
        ServiceState::Changing => "starting or stopping",
    };
    let build = if is_installed() {
        let build = fs::read(paths::control_exe())
            .ok()
            .as_deref()
            .and_then(Build::of)
            .map_or_else(|| "no build stamp".to_owned(), |build| build.to_string());
        format!("\n  installed      {build}")
    } else {
        String::new()
    };
    let client = paths::client_config_file();
    format!(
        "Spawn Control {}{build}\n  service        {state}\n  data           {}\n  your settings  {}",
        env!("CARGO_PKG_VERSION"),
        paths::control_data_dir().display(),
        if client.exists() {
            client.display().to_string()
        } else {
            "none (install Spawn Control on this machine, or set SPAWN_URL, \
             SPAWN_FINGERPRINT and SPAWN_TOKEN)"
                .to_owned()
        },
    )
}

/// Whether Spawn Control is installed on this machine.
#[must_use]
pub fn is_installed() -> bool {
    install::service_state(paths::CONTROL_SERVICE) != ServiceState::Missing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_setups_carry_the_agent_and_the_join_code() {
        let dir = tempfile::tempdir().unwrap();
        let key = spawn_core::identity::NodeIdentity::generate()
            .unwrap()
            .public_key();
        let fingerprint = spawn_core::identity::Fingerprint::of(&key);
        let bundle = Bundle::parse(&Bundle::assemble(
            b"control program",
            &[
                ("agent-windows-x86_64", b"windows agent"),
                ("agent-linux-x86_64", b"linux agent"),
            ],
        ))
        .unwrap();
        let created = EnrollTokenCreated {
            token_id: "e_1".into(),
            token: format!("se_{}", "cd".repeat(32)),
            expires_at: 0,
            prefilled: false,
            max_uses: 100,
            join: Some(spawn_api::node::JoinInfo {
                key: key.to_hex(),
                relay: None,
                addresses: vec!["10.0.0.5:4433".into()],
                fingerprint: fingerprint.to_string(),
            }),
        };
        let files = write_node_setups(&bundle, &created, dir.path(), None).unwrap();
        assert_eq!(files.len(), 2);
        let windows = Bundle::read(&dir.path().join("Spawn Node Setup.exe")).unwrap();
        assert_eq!(windows.exe, b"windows agent");
        let code = JoinCode::decode(
            std::str::from_utf8(windows.get(join::BUNDLE_ENTRY).unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(code.addresses, vec!["10.0.0.5:4433"]);
        assert_eq!(code.key, key);
        assert_eq!(code.relay, None, "public relays");
        assert_eq!(code.fingerprint(), fingerprint);
        assert_eq!(code.token, created.token);

        let plain = Bundle::parse(b"control program").unwrap();
        assert!(write_node_setups(&plain, &created, dir.path(), None).is_err());
    }

    /// A setup file as `cargo xtask dist` makes it, built at `unix`.
    fn stamped(unix: i64, extra: &[u8]) -> Vec<u8> {
        let stamp = format!("unix = {unix}\ncommit = abc1234\n");
        Bundle::assemble(
            b"control program",
            &[
                ("agent-windows-x86_64", extra),
                (BUILD_ENTRY, stamp.as_bytes()),
            ],
        )
    }

    #[test]
    fn builds_are_read_from_the_stamp() {
        let build = Build::of(&stamped(1_765_702_800, b"")).unwrap();
        assert_eq!(build.unix, 1_765_702_800);
        assert_eq!(build.commit, "abc1234");
        assert_eq!(build.to_string(), "built 2025-12-14T09:00:00Z from abc1234");
        assert_eq!(Build::of(b"control program"), None, "no stamp");
    }

    #[test]
    fn a_double_click_updates_only_to_a_newer_build() {
        let (old, new) = (stamped(100, b"a"), stamped(200, b"b"));
        assert_eq!(setup_action(Some(&old), &new), SetupAction::Update);
        assert_eq!(setup_action(Some(&new), &new), SetupAction::Current);
        assert_eq!(setup_action(Some(&new), &old), SetupAction::Older);
        assert_eq!(
            setup_action(Some(&new), &stamped(200, b"c")),
            SetupAction::Current,
            "same build time: the same build"
        );
        // An installed program from before stamps, or one that cannot be
        // read, is replaced by a stamped setup.
        assert_eq!(
            setup_action(Some(b"control program"), &new),
            SetupAction::Update
        );
        assert_eq!(setup_action(None, &new), SetupAction::Update);
        // A program without a stamp (a development build) never replaces
        // the installed one, unless it is that very program.
        assert_eq!(
            setup_action(Some(&new), b"control program"),
            SetupAction::Unstamped
        );
        assert_eq!(
            setup_action(Some(b"control program"), b"control program"),
            SetupAction::Current
        );
    }
}
