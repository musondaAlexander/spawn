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
//!    Prepares Claude Code for them too ([`crate::claude`]): its own
//!    technician token in `claude.conf`, the Spawn skill and permissions.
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
use spawn_api::node::{EnrollTokenCreated, JoinInfo};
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
use spawn_orch_web::{SetupFile, SetupFiles, SetupPlatform};

use crate::{
    claude, dashboard, migrations,
    server::{
        CONTROL_CONF, DEFAULT_DASHBOARD_PORT, DEFAULT_LISTEN, DEFAULT_QUIC_LISTEN, SERVER_MODE,
        ServeConfig, load_identity,
    },
};

/// Agent programs a full build carries, and the setup file made from each.
pub const AGENT_ENTRIES: [(&str, &str); 2] = [
    ("agent-windows-x86_64", "Spawn Node Setup.exe"),
    ("agent-linux-x86_64", "spawn-node-setup-linux-x86_64"),
];
/// The Spawn window's program (Windows), which a full build also carries.
/// A Windows node setup file is that program with the agent and the join
/// code appended, so the person sees a window rather than a terminal.
pub const WINDOW_ENTRY: &str = "window-windows-x86_64";
/// The desktop app (Windows), which a full Windows build also carries.
pub const APP_ENTRY: &str = "app-windows-x86_64";
/// Its file, beside this program: it looks for `spawn.exe` there.
const APP_FILE: &str = "spawn-desktop.exe";
/// Its name in the Start menu.
const APP_SHORTCUT: &str = "Spawn Control";
/// Node setup files work for 30 days…
pub const NODE_SETUP_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
/// …for up to this many machines.
pub const NODE_SETUP_USES: u32 = 100;
/// The installer's tokens (the person's and Claude's) last a year; running
/// setup again renews them.
const TOKEN_TTL: Duration = Duration::from_secs(365 * 24 * 3600);
const FIREWALL_RULE: &str = "Spawn Control (nodes)";
#[cfg(windows)]
const UNINSTALL_KEY: &str = "Spawn";
const CLIENT_CONF: &str = "client.conf";
/// The bundle entry `cargo xtask dist` stamps each setup file with: when it
/// was built (`unix`, seconds since 1970 UTC) and from which `commit`.
pub const BUILD_ENTRY: &str = "build";
/// The bundle entry that makes a setup file install the server edition; its
/// content is not read.
pub const SERVER_ENTRY: &str = "server-edition";

/// Whether `program` is a setup file of the server edition.
pub(crate) fn is_server_setup(program: &[u8]) -> bool {
    Bundle::parse(program).is_ok_and(|bundle| bundle.get(SERVER_ENTRY).is_some())
}

/// Whether the settings in `data_dir` make this machine a server.
fn is_server(data_dir: &Path) -> bool {
    Conf::load(&data_dir.join(CONTROL_CONF))
        .ok()
        .flatten()
        .is_some_and(|conf| conf.get(SERVER_MODE) == Some("on"))
}

/// Turns the settings `text` into a server's, keeping everything else.
fn with_server_mode(text: &str) -> String {
    let mut out: String = text
        .lines()
        .filter(|line| {
            line.split_once('=')
                .is_none_or(|(name, _)| name.trim() != SERVER_MODE)
        })
        .fold(String::new(), |out, line| out + line + "\n");
    out.push_str(SERVER_MODE);
    out.push_str(" = on\n");
    out
}

/// This server's number, from the key in `data_dir`.
///
/// # Errors
/// If this machine is not a server, or its key cannot be read.
pub fn server_number(data_dir: &Path) -> anyhow::Result<String> {
    if !is_server(data_dir) {
        return Err(anyhow!(
            "this Spawn Control is not a server: set `server_mode = on` in control.conf and \
             restart the Spawn service, or run the Spawn Server setup"
        ));
    }
    let (identity, _) = load_identity(data_dir)?;
    Ok(spawn_orch_relay::server_number(&identity.public_key()))
}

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
    let action = if !is_installed() {
        SetupAction::Install
    } else {
        match setup_action(installed.as_deref(), &this) {
            // The server setup of the same build still has something to do
            // on a controller. The installed program says which it came from,
            // because the settings are only readable as administrator.
            SetupAction::Current
                if is_server_setup(&this) && !installed.as_deref().is_some_and(is_server_setup) =>
            {
                SetupAction::Update
            }
            action => action,
        }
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

/// The join code nodes enrol with: how they reach this control machine
/// (`info`) and an enrolment `token`.
fn join_code(info: &JoinInfo, token: &str) -> anyhow::Result<String> {
    let key = join::parse_key(&info.key)
        .ok_or_else(|| anyhow!("the control service reported an invalid key"))?;
    Ok(JoinCode {
        key,
        relay: info.relay.clone(),
        addresses: info.addresses.clone(),
        token: token.to_owned(),
    }
    .encode())
}

/// The agent program called `entry` in `bundle` with `code` appended: a node
/// setup file. The Windows one is the window's program with both appended,
/// when this build carries it. `None` if this build does not carry the
/// agent program.
fn node_setup(bundle: &Bundle, entry: &str, code: &str) -> Option<Vec<u8>> {
    let agent = bundle.get(entry)?;
    let code = code.as_bytes();
    Some(match bundle.get(WINDOW_ENTRY) {
        Some(window) if entry == AGENT_ENTRIES[0].0 => Bundle::assemble(
            window,
            &[(join::AGENT_ENTRY, agent), (join::BUNDLE_ENTRY, code)],
        ),
        _ => Bundle::assemble(agent, &[(join::BUNDLE_ENTRY, code)]),
    })
}

/// The bundle entry and file name of `platform`'s node setup.
const fn agent_entry(platform: SetupPlatform) -> (&'static str, &'static str) {
    match platform {
        SetupPlatform::Windows => AGENT_ENTRIES[0],
        SetupPlatform::Linux => AGENT_ENTRIES[1],
    }
}

/// Makes node setup files for the dashboard from the agent programs this
/// program carries, the same files setup puts on the Desktop.
pub struct NodeSetupFiles {
    join: JoinInfo,
    platforms: Vec<SetupPlatform>,
}

impl NodeSetupFiles {
    /// Reads which agent programs this build carries (blocking). `join` is
    /// how nodes reach this control machine.
    #[must_use]
    pub fn new(join: JoinInfo) -> Self {
        let platforms = match Bundle::read_own() {
            Ok(bundle) => Self::carried(&bundle),
            Err(err) => {
                tracing::warn!(%err, "cannot read this program; no node setup files to offer");
                Vec::new()
            }
        };
        Self { join, platforms }
    }

    fn carried(bundle: &Bundle) -> Vec<SetupPlatform> {
        [SetupPlatform::Windows, SetupPlatform::Linux]
            .into_iter()
            .filter(|platform| bundle.get(agent_entry(*platform).0).is_some())
            .collect()
    }

    fn file(
        &self,
        bundle: &Bundle,
        platform: SetupPlatform,
        token: &str,
    ) -> anyhow::Result<SetupFile> {
        let (entry, file_name) = agent_entry(platform);
        let bytes = node_setup(bundle, entry, &join_code(&self.join, token)?)
            .ok_or_else(|| anyhow!("this build of spawn does not carry that agent program"))?;
        Ok(SetupFile {
            file_name: file_name.to_owned(),
            bytes,
        })
    }
}

impl SetupFiles for NodeSetupFiles {
    fn platforms(&self) -> Vec<SetupPlatform> {
        self.platforms.clone()
    }

    fn build(&self, platform: SetupPlatform, token: &str) -> Result<SetupFile, String> {
        let bundle =
            Bundle::read_own().map_err(|err| format!("cannot read this program: {err}"))?;
        self.file(&bundle, platform, token)
            .map_err(|err| format!("{err:#}"))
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
    let code = join_code(info, &created.token)?;
    let mut written = Vec::new();
    for (entry, file) in AGENT_ENTRIES {
        let Some(setup) = node_setup(bundle, entry, &code) else {
            continue;
        };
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

/// A token setup issued: `(token, token_id)`.
type Issued = (String, String);

/// Issues the installer's tokens, revoking the ones a previous install made
/// (`previous`: their ids from `client.conf` and `claude.conf`): the
/// person's admin token, and Claude's technician token. Claude's failing
/// (say a user `claude` with another role already exists) does not stop
/// setup.
async fn issue_tokens(
    data_dir: &Path,
    user: &str,
    previous: [Option<String>; 2],
) -> anyhow::Result<(Issued, anyhow::Result<Issued>)> {
    let db = Db::open(&data_dir.join("spawn.db")).await?;
    db.migrate(migrations())
        .await
        .context("migrating the database")?;
    let registry = Registry::new(db.clone(), Arc::new(SystemClock), EventBus::new());
    let [previous_admin, previous_claude] = previous;
    if let Some(previous) = previous_admin {
        let _ = registry
            .revoke_api_token(&previous, "replaced by a new install")
            .await;
    }
    let admin = registry
        .issue_api_token(IssueApiToken {
            user: user.to_owned(),
            role: Role::Admin,
            scopes: Some(Scope::ALL.to_vec()),
            ttl: Some(TOKEN_TTL),
        })
        .await
        .map_err(|err| anyhow!("creating the admin token: {err}"))?;
    // The role's default scopes, which never include the human-only ones.
    let claude = registry
        .issue_api_token(IssueApiToken {
            user: claude::USER.to_owned(),
            role: Role::Technician,
            scopes: None,
            ttl: Some(TOKEN_TTL),
        })
        .await
        .map(|issued| (issued.secret.expose().to_owned(), issued.token_id))
        .map_err(|err| anyhow!("{err}"));
    // Only once there is a new one, so Claude never ends up with none.
    if let (Ok(_), Some(previous)) = (&claude, previous_claude) {
        let _ = registry
            .revoke_api_token(&previous, "replaced by a new install")
            .await;
    }
    db.close().await;
    Ok(((admin.secret.expose().to_owned(), admin.token_id), claude))
}

/// The id of the token a settings file setup wrote holds.
fn token_id_in(path: &Path) -> Option<String> {
    Conf::load(path)
        .ok()
        .flatten()
        .and_then(|conf| conf.get("token_id").map(str::to_owned))
}

/// Gives Claude Code its own key, the Spawn skill and the permissions
/// (see [`crate::claude`]). Failures are reported; setup carries on.
fn prepare_claude(
    invoker: &Invoker,
    progress: &mut Progress,
    settings: &Settings,
    issued: anyhow::Result<Issued>,
) {
    let conf = invoker.config_dir.join(paths::CLAUDE_CONF);
    let key = issued.and_then(|(token, token_id)| {
        install::write_user_file(
            invoker,
            &conf,
            &Conf::render(
                "Spawn CLI settings Claude Code uses on this computer, written by Spawn\n\
                 Control setup. The token (user claude, role technician) can look at\n\
                 machines and run commands, but never approve or remove them. Keep this\n\
                 file private.",
                &[
                    ("url", &settings.url),
                    ("fingerprint", &settings.fingerprint.to_string()),
                    ("token", &token),
                    ("token_id", &token_id),
                ],
            ),
        )
        .map_err(anyhow::Error::from)
    });
    match key {
        Ok(()) => progress.say(format!(
            "  claude code    its own key (user {}, technician) in {}",
            claude::USER,
            conf.display()
        )),
        Err(err) => progress.say(format!(
            "  warning        Claude Code was not given its own key ({err:#}); \
             it uses yours until setup runs again"
        )),
    }
    match claude::install_skill(invoker) {
        Ok(path) => progress.say(format!(
            "                 the Spawn skill, {}",
            path.display()
        )),
        Err(err) => progress.say(format!(
            "  warning        the Spawn skill was not added: {err:#}"
        )),
    }
    match claude::install_permissions(invoker) {
        Ok(path) => progress.say(format!(
            "                 permissions for spawn commands, {}",
            path.display()
        )),
        Err(err) => progress.say(format!(
            "  warning        Claude Code's permissions were not added ({err:#}); \
             it asks before each spawn command"
        )),
    }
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
        install::install_file(&bytes, &program, true).inspect_err(|_| {
            // Nobody may be at the screen: keep the old one running.
            if spawn_core::update::updating() {
                let _ = install::start_service(paths::CONTROL_SERVICE);
            }
        })?;
    }
    progress.say(format!("  program        {}", program.display()));
    install_app(&bytes, &paths::control_install_dir(), progress);

    if spawn_core::update::updating() {
        // An installed Spawn replaces itself, with nobody at the screen: the
        // program only. Keys, settings and Claude's files belong to people
        // whom this process, which runs as the system, knows nothing of.
        install::start_service(paths::CONTROL_SERVICE)?;
        #[cfg(windows)]
        register(&program, progress);
        progress.say("\nSpawn Control is up to date and running.");
        return Ok(());
    }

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
             (empty: detected automatically). Make new node setup files after changes.\n\
             dashboard_port: the dashboard's port. It only ever opens on this machine;\n\
             0 turns it off.\n\
             server_mode: on makes this a server that other computers and controllers can\n\
             join by its number.",
            &[
                ("listen", DEFAULT_LISTEN),
                ("quic_listen", DEFAULT_QUIC_LISTEN),
                ("relay", "default"),
                ("advertise", ""),
                ("dashboard_port", &DEFAULT_DASHBOARD_PORT.to_string()),
                (SERVER_MODE, "off"),
            ],
        );
        fs::write(&conf_path, text).context("writing control.conf")?;
    }
    if is_server_setup(&bytes) && !is_server(&data_dir) {
        let text = fs::read_to_string(&conf_path).context("reading control.conf")?;
        fs::write(&conf_path, with_server_mode(&text)).context("writing control.conf")?;
    }
    let config = ServeConfig::resolve(Some(data_dir.clone()), None, None, Vec::new(), None)?;
    let (identity, _) = load_identity(&data_dir)?;
    progress.say(format!("  data           {}", data_dir.display()));
    progress.say(format!("  fingerprint    {}", identity.fingerprint()));

    let client_conf = invoker.config_dir.join(CLIENT_CONF);
    let previous = [
        token_id_in(&client_conf),
        token_id_in(&invoker.config_dir.join(paths::CLAUDE_CONF)),
    ];
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting the runtime")?;
    let ((token, token_id), claude_token) =
        runtime.block_on(issue_tokens(&data_dir, &invoker.user, previous))?;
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
    prepare_claude(invoker, progress, &settings, claude_token);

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
    register(&program, progress);
    if cfg!(windows)
        && installed_app().is_none()
        && let Err(err) = install::add_start_menu_shortcut(
            dashboard::SHORTCUT,
            &program,
            "dashboard --pause-on-error",
            "See your machines, connect new ones and run commands on them",
        )
    {
        progress.say(format!(
            "  warning        not added to the Start menu ({err}); use `spawn dashboard`"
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
            progress.say(format!(
                "\nTo help someone:\n  \
                 1. Send them the setup file and ask them to run it (double-click on\n     \
                 Windows; `sudo` on Linux).\n  \
                 2. It shows them a code. Ask them to read it to you.\n  \
                 3. Type the code into {}.\n\
                 New setup files are made there too.",
                if installed_app().is_some() {
                    "Spawn Control (in the Start menu)"
                } else if cfg!(windows) {
                    "the dashboard: Start menu > Spawn Dashboard, or `spawn dashboard`"
                } else {
                    "the dashboard: `spawn dashboard`"
                }
            ));
        }
        Err(err) => {
            progress.say(connect);
            progress.say(format!(
                "\nSpawn Control is running, but no node setup files were made: {err:#}"
            ));
        }
    }
    if config.server {
        progress.say(format!(
            "\nThis computer is a Spawn server. Its number is\n\n    {}\n\n\
             Type it into Spawn on the computers and controllers that should join, under\n\
             Server. Approve them in the dashboard here, or with `spawn admin controllers`\n\
             and `spawn node pending`.",
            spawn_orch_relay::server_number(&identity.public_key())
        ));
    }
    progress.say("\nSpawn Control is installed and running.");
    Ok(())
}

/// The installed desktop app, if there is one.
#[must_use]
pub fn installed_app() -> Option<PathBuf> {
    let app = paths::control_install_dir().join(APP_FILE);
    (cfg!(windows) && app.is_file()).then_some(app)
}

/// Writes the desktop app that `setup` carries into `dir`. Whether it did.
fn write_app(setup: &[u8], dir: &Path) -> Result<bool, String> {
    let bundle = Bundle::parse(setup).map_err(|err| err.to_string())?;
    let Some(app) = bundle.get(APP_ENTRY) else {
        return Ok(false);
    };
    install::install_file(app, &dir.join(APP_FILE), true).map_err(|err| err.to_string())?;
    Ok(true)
}

/// Installs the desktop app and its Start menu entry, also during an update
/// by the service. Spawn Control works without it: a failure is a warning.
fn install_app(setup: &[u8], dir: &Path, progress: &mut Progress) {
    if !cfg!(windows) {
        return;
    }
    let added = write_app(setup, dir).and_then(|written| {
        if written {
            install::add_start_menu_shortcut(
                APP_SHORTCUT,
                &dir.join(APP_FILE),
                "",
                "See your machines, help the people at them and run commands",
            )
            .map_err(|err| err.to_string())?;
            // The app has everything it opened in the browser.
            install::remove_start_menu_shortcut(dashboard::SHORTCUT);
        }
        Ok(written)
    });
    match added {
        Ok(true) => progress.say(format!("  app            Start menu > {APP_SHORTCUT}")),
        Ok(false) => {}
        Err(err) => progress.say(format!(
            "  warning        the desktop app was not installed ({err}); use `spawn dashboard`"
        )),
    }
}

/// Lists this version under Apps & Features.
#[cfg(windows)]
fn register(program: &Path, progress: &mut Progress) {
    if let Err(err) = install::register_uninstall(&install::UninstallEntry {
        key: UNINSTALL_KEY.to_owned(),
        display_name: "Spawn Control".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        exe: program.to_path_buf(),
        uninstall_args: "uninstall --pause".to_owned(),
    }) {
        progress.say(format!(
            "  warning        not added to Apps & Features ({err}); remove with `spawn uninstall`"
        ));
    }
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
    install::remove_start_menu_shortcut(dashboard::SHORTCUT);
    install::remove_start_menu_shortcut(APP_SHORTCUT);
    let _ = fs::remove_file(invoker.config_dir.join(CLIENT_CONF));
    let _ = fs::remove_file(invoker.config_dir.join(paths::CLAUDE_CONF));
    install::remove_spawn_dir_if_empty(&invoker.config_dir);
    let problems = claude::uninstall(&invoker.home, &invoker.config_dir);
    if problems.is_empty() {
        progress.say("  removed        Claude Code's Spawn skill and permissions");
    }
    for problem in problems {
        progress.say(format!("  warning        not cleaned up: {problem}"));
    }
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
    let claude = paths::client_config_dir().join(paths::CLAUDE_CONF);
    let claude = if claude.exists() {
        format!(
            "\n  claude code    {} (what spawn uses when Claude Code runs it)",
            claude.display()
        )
    } else {
        String::new()
    };
    format!(
        "Spawn Control {}{build}\n  service        {state}\n  data           {}\n  your settings  {}{claude}",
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
    fn the_server_setup_turns_a_controller_into_a_server() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join(CONTROL_CONF);
        let before = "# Mine\nlisten = 0.0.0.0:9443\nserver_mode = off\nadvertise = a:1, b:2\n";
        fs::write(&conf, before).unwrap();
        assert!(!is_server(dir.path()));
        assert!(server_number(dir.path()).is_err());
        fs::write(&conf, with_server_mode(before)).unwrap();
        assert!(is_server(dir.path()));
        assert_eq!(server_number(dir.path()).unwrap().len(), 24);
        let after = Conf::load(&conf).unwrap().unwrap();
        assert_eq!(after.get("listen"), Some("0.0.0.0:9443"));
        assert_eq!(after.list("advertise"), ["a:1", "b:2"]);

        let server = Bundle::assemble(b"spawn", &[(SERVER_ENTRY, b"")]);
        assert!(is_server_setup(&server));
        assert!(!is_server_setup(&Bundle::assemble(
            b"spawn",
            &[(BUILD_ENTRY, b"")]
        )));
    }

    #[tokio::test]
    async fn setup_gives_claude_its_own_limited_key_and_renews_both() {
        let dir = tempfile::tempdir().unwrap();
        let ((admin, admin_id), claude) = issue_tokens(dir.path(), "alex", [None, None])
            .await
            .unwrap();
        let (claude, claude_id) = claude.unwrap();
        let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
        let registry = Registry::new(db.clone(), Arc::new(SystemClock), EventBus::new());
        let theirs = registry.authenticate(&admin).await.unwrap();
        assert_eq!((theirs.user(), theirs.role()), ("alex", Role::Admin));
        let own = registry.authenticate(&claude).await.unwrap();
        assert_eq!((own.user(), own.role()), (claude::USER, Role::Technician));
        assert!(own.has(Scope::NodeExec) && own.has(Scope::NodeRead));
        assert!(!own.has(Scope::NodeApprove) && !own.has(Scope::NodeRevoke));
        // Setup again: new keys, and the old ones stop working.
        let ((admin2, _), claude2) =
            issue_tokens(dir.path(), "alex", [Some(admin_id), Some(claude_id)])
                .await
                .unwrap();
        assert!(registry.authenticate(&admin).await.is_err());
        assert!(registry.authenticate(&claude).await.is_err());
        assert!(registry.authenticate(&admin2).await.is_ok());
        assert!(registry.authenticate(&claude2.unwrap().0).await.is_ok());
        db.close().await;
    }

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

        // The dashboard's downloads are the same files.
        let files = NodeSetupFiles {
            join: created.join.clone().unwrap(),
            platforms: NodeSetupFiles::carried(&bundle),
        };
        assert_eq!(
            files.platforms(),
            [SetupPlatform::Windows, SetupPlatform::Linux]
        );
        for platform in files.platforms() {
            let made = files.file(&bundle, platform, &created.token).unwrap();
            let on_disk = fs::read(dir.path().join(&made.file_name)).unwrap();
            assert_eq!(made.bytes, on_disk, "{platform:?}");
        }
        assert!(NodeSetupFiles::carried(&plain).is_empty());
        assert!(
            files
                .file(&plain, SetupPlatform::Linux, &created.token)
                .is_err()
        );
    }

    #[test]
    fn the_windows_node_setup_is_the_window_carrying_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let key = spawn_core::identity::NodeIdentity::generate()
            .unwrap()
            .public_key();
        let bundle = Bundle::parse(&Bundle::assemble(
            b"control program",
            &[
                ("agent-windows-x86_64", b"windows agent"),
                (WINDOW_ENTRY, b"spawn window"),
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
                addresses: Vec::new(),
                fingerprint: spawn_core::identity::Fingerprint::of(&key).to_string(),
            }),
        };
        write_node_setups(&bundle, &created, dir.path(), None).unwrap();
        let windows = Bundle::read(&dir.path().join("Spawn Node Setup.exe")).unwrap();
        assert_eq!(windows.exe, b"spawn window");
        assert_eq!(windows.get(join::AGENT_ENTRY), Some(&b"windows agent"[..]));
        let code = std::str::from_utf8(windows.get(join::BUNDLE_ENTRY).unwrap()).unwrap();
        assert_eq!(JoinCode::decode(code).unwrap().token, created.token);
        // Linux has no window: its setup file is the agent, as before.
        let linux = Bundle::read(&dir.path().join("spawn-node-setup-linux-x86_64")).unwrap();
        assert_eq!(linux.exe, b"linux agent");
        assert_eq!(linux.get(join::AGENT_ENTRY), None);
    }

    /// The app is written from a setup file that carries it, over an older
    /// one, and a build without it leaves things as they are.
    #[test]
    fn setup_writes_the_app_it_carries() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join(APP_FILE);
        assert_eq!(write_app(b"plain program", dir.path()), Ok(false));
        let without = Bundle::assemble(b"control", &[(BUILD_ENTRY, b"unix = 1\n")]);
        assert_eq!(write_app(&without, dir.path()), Ok(false));
        assert!(!app.exists());
        for version in [&b"first"[..], b"second"] {
            let setup = Bundle::assemble(b"control", &[(APP_ENTRY, version)]);
            assert_eq!(write_app(&setup, dir.path()), Ok(true));
            assert_eq!(fs::read(&app).unwrap(), version);
        }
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
