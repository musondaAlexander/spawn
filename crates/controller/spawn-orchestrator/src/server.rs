//! The control service itself: relay, registry, HTTPS API. Run in the
//! foreground (`spawn serve`) or by the service manager (`spawn service`).

use std::{
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::Context;
use axum::serve::ListenerExt as _;
use metrics_exporter_prometheus::PrometheusBuilder;
use spawn_api::node::JoinInfo;
use spawn_core::{
    conf::Conf,
    identity::NodeIdentity,
    paths,
    update::{Source, run_setup},
};
use spawn_orch_assistant::{Assistant, Chats, Models, SpawnHands};
use spawn_orch_kernel::{Db, EventBus, SystemClock};
use spawn_orch_registry::Registry;
use spawn_orch_relay::{CodeDirectory, Relay, RelayConfig, Relays, server_number};
use spawn_orch_scheduler::{OUTPUT_RETENTION, Scheduler};
use spawn_orch_tickets::Tickets;
use spawn_orch_web::{Dashboard, ReadinessCheck, WebConfig, WebState};
use tokio::sync::watch;

use crate::{
    RegistryDirectory, SEEN_FLUSH_INTERVAL, disconnect_revoked, flush_seen, https, keep_seen_fresh,
    migrations, setup::NodeSetupFiles, tunnel, updates::ControlUpdates,
};

/// How often rate-limiter and metrics housekeeping runs.
const UPKEEP_INTERVAL: Duration = Duration::from_secs(5);
/// How often job output older than its retention is deleted.
const OUTPUT_PURGE_INTERVAL: Duration = Duration::from_secs(24 * 3600);
/// How often `/readyz` re-checks that the database answers.
const DB_PING_INTERVAL: Duration = Duration::from_secs(5);
/// How long a database ping may take before the check fails.
const DB_PING_TIMEOUT: Duration = Duration::from_secs(2);

/// How long open dashboard pages may delay stopping the service.
const DASHBOARD_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// The control service's settings file, in its data directory.
pub const CONTROL_CONF: &str = "control.conf";
/// Default HTTPS API address: this machine only.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:8443";
/// Default node (QUIC) address: all interfaces, so nodes can reach it.
pub const DEFAULT_QUIC_LISTEN: &str = "0.0.0.0:4433";
/// Default port of the local dashboard.
pub const DEFAULT_DASHBOARD_PORT: u16 = 8444;
/// Default port on which a controller opens its server's dashboard.
pub const DEFAULT_SERVER_PORT: u16 = 8445;
/// The address it opens on: see [`tunnel`].
const SERVER_HOST: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
/// The setting in `control.conf` that makes this machine a server: `on` or
/// `off`.
pub const SERVER_MODE: &str = "server_mode";
/// Which server this controller joined, in its data directory.
const SERVER_CONF: &str = "server.conf";

/// Resolved service settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServeConfig {
    /// Key, database, settings and logs.
    pub data_dir: PathBuf,
    /// HTTPS API address.
    pub listen: SocketAddr,
    /// Node QUIC address.
    pub quic_listen: SocketAddr,
    /// Direct address hints given to nodes (`host:port`).
    pub advertise: Vec<String>,
    /// Relay servers: the public ones by default.
    pub relays: Relays,
    /// Where computers are looked up by connect code (`code_directory` in
    /// `control.conf`): the public directory unless the relays are custom
    /// or off.
    pub codes: CodeDirectory,
    /// The local dashboard's address; `None` when it is turned off. Plain
    /// HTTP, so [`ServeConfig::resolve`] only ever puts it on 127.0.0.1 (the
    /// setting is a port, not an address) and [`serve`] refuses any other.
    pub dashboard: Option<SocketAddr>,
    /// Server edition (`server_mode = on`): computers and controllers may ask
    /// to join by this machine's number.
    pub server: bool,
    /// Where a controller opens the dashboard of the server it joined;
    /// `None` when turned off (`server_port = 0`).
    pub server_dashboard: Option<SocketAddr>,
    /// Where new versions of Spawn come from; `None` when turned off.
    pub updates: Option<Source>,
}

impl ServeConfig {
    /// Flags and environment first, then `control.conf` in the data
    /// directory, then defaults. Advertised addresses stay as configured:
    /// the service detects them when it starts if none are set
    /// ([`detect_advertise`]), because detection opens a UDP socket and a
    /// setup that only reads the settings must not (Windows would ask
    /// whether to allow the setup program through the firewall).
    ///
    /// # Errors
    /// If `control.conf` is malformed.
    pub fn resolve(
        data_dir: Option<PathBuf>,
        listen: Option<SocketAddr>,
        quic_listen: Option<SocketAddr>,
        advertise: Vec<String>,
        relays: Option<Relays>,
    ) -> anyhow::Result<Self> {
        let data_dir = data_dir.unwrap_or_else(paths::control_data_dir);
        let conf = Conf::load(&data_dir.join(CONTROL_CONF))?.unwrap_or_default();
        let address = |given: Option<SocketAddr>, key: &str, default: &str| -> anyhow::Result<_> {
            match given {
                Some(address) => Ok(address),
                None => conf
                    .get(key)
                    .unwrap_or(default)
                    .parse()
                    .with_context(|| format!("{CONTROL_CONF}: invalid {key}")),
            }
        };
        let listen = address(listen, "listen", DEFAULT_LISTEN)?;
        let quic_listen = address(quic_listen, "quic_listen", DEFAULT_QUIC_LISTEN)?;
        let advertise = if advertise.is_empty() {
            conf.list("advertise")
        } else {
            advertise
        };
        let relays = match relays {
            Some(relays) => relays,
            None => conf
                .get("relay")
                .unwrap_or("default")
                .parse()
                .with_context(|| format!("{CONTROL_CONF}: invalid relay"))?,
        };
        let codes = match conf.get("code_directory") {
            Some(codes) => codes
                .parse()
                .with_context(|| format!("{CONTROL_CONF}: invalid code_directory"))?,
            None => CodeDirectory::for_relays(&relays),
        };
        let dashboard_port: u16 = conf
            .get("dashboard_port")
            .map_or(Ok(DEFAULT_DASHBOARD_PORT), str::parse)
            .with_context(|| format!("{CONTROL_CONF}: invalid dashboard_port"))?;
        let dashboard =
            (dashboard_port != 0).then(|| SocketAddr::from((Ipv4Addr::LOCALHOST, dashboard_port)));
        // Anything else is an error: a server that quietly runs as a
        // controller, or the other way round, would be hard to notice.
        let server = match conf.get(SERVER_MODE) {
            None | Some("off") => false,
            Some("on") => true,
            Some(_) => anyhow::bail!("{CONTROL_CONF}: {SERVER_MODE} is on or off"),
        };
        let server_port: u16 = conf
            .get("server_port")
            .map_or(Ok(DEFAULT_SERVER_PORT), str::parse)
            .with_context(|| format!("{CONTROL_CONF}: invalid server_port"))?;
        let server_dashboard =
            (server_port != 0).then(|| SocketAddr::from((SERVER_HOST, server_port)));
        Ok(Self {
            data_dir,
            listen,
            quic_listen,
            advertise,
            relays,
            codes,
            dashboard,
            server,
            server_dashboard,
            updates: Source::from_conf(&conf)
                .map_err(|setting| anyhow::anyhow!("{CONTROL_CONF}: invalid {setting}"))?,
        })
    }

    /// The `https://` URL a CLI on this machine uses.
    #[must_use]
    pub fn local_url(&self) -> String {
        let port = self.listen.port();
        if self.listen.ip().is_unspecified() || self.listen.ip().is_loopback() {
            format!("https://127.0.0.1:{port}")
        } else {
            format!("https://{}", self.listen)
        }
    }
}

/// Addresses nodes can probably reach this machine on: the address of the
/// interface with the default route, then the host name.
#[must_use]
pub fn detect_advertise(quic_listen: SocketAddr) -> Vec<String> {
    let port = quic_listen.port();
    let mut out = Vec::new();
    if !quic_listen.ip().is_unspecified() && !quic_listen.ip().is_loopback() {
        out.push(quic_listen.to_string());
    } else if let Some(ip) = UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            // Connecting a UDP socket sends nothing; it only picks a route.
            socket.connect("192.0.2.1:9")?;
            socket.local_addr()
        })
        .ok()
        .map(|addr| addr.ip())
        .filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
    {
        out.push(format!("{ip}:{port}"));
    }
    if let Some(host) = machine_name() {
        out.push(format!("{host}:{port}"));
    }
    if out.is_empty() {
        out.push(format!("127.0.0.1:{port}"));
    }
    out
}

/// Whether this is the installed program, not one started from elsewhere.
fn is_installed_program() -> bool {
    let own = std::env::current_exe().and_then(std::fs::canonicalize);
    let installed = std::fs::canonicalize(paths::control_exe());
    matches!((own, installed), (Ok(own), Ok(installed)) if own == installed)
}

/// This computer's name, if it has one.
fn machine_name() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// Loads (or creates) the control key and writes its public fingerprint
/// next to it.
///
/// # Errors
/// If the key cannot be loaded, created or the fingerprint written.
pub fn load_identity(data_dir: &Path) -> anyhow::Result<(NodeIdentity, bool)> {
    let key_file = data_dir.join("orchestrator.key");
    let (identity, created) = NodeIdentity::load_or_create(&key_file)
        .with_context(|| format!("loading the control key {}", key_file.display()))?;
    std::fs::write(
        data_dir.join("orchestrator.fingerprint"),
        format!("{}\n", identity.fingerprint()),
    )
    .context("writing orchestrator.fingerprint")?;
    Ok((identity, created))
}

/// `/readyz` check: the relay is accepting node connections.
struct RelayAccepting(Arc<AtomicBool>);

impl ReadinessCheck for RelayAccepting {
    fn name(&self) -> &'static str {
        "relay"
    }

    fn status(&self) -> Result<(), String> {
        if self.0.load(Ordering::Relaxed) {
            Ok(())
        } else {
            Err("relay is not accepting connections".into())
        }
    }
}

/// `/readyz` check: the database answered its last ping.
struct DatabaseReachable(Arc<AtomicBool>);

impl ReadinessCheck for DatabaseReachable {
    fn name(&self) -> &'static str {
        "database"
    }

    fn status(&self) -> Result<(), String> {
        if self.0.load(Ordering::Relaxed) {
            Ok(())
        } else {
            Err("database did not answer its last ping".into())
        }
    }
}

/// Pings the database every [`DB_PING_INTERVAL`] and records the result.
async fn watch_database(db: Db, reachable: Arc<AtomicBool>) {
    let mut tick = tokio::time::interval(DB_PING_INTERVAL);
    loop {
        tick.tick().await;
        let ok = matches!(
            tokio::time::timeout(DB_PING_TIMEOUT, db.ping()).await,
            Ok(Ok(()))
        );
        if reachable.swap(ok, Ordering::Relaxed) != ok {
            if ok {
                tracing::info!("database reachable again");
            } else {
                tracing::error!("database ping failed");
            }
        }
    }
}

/// Opens the dashboard's listener. The dashboard is a convenience: if its
/// port is taken, the service runs without it.
async fn bind_dashboard(
    address: Option<SocketAddr>,
) -> Option<(tokio::net::TcpListener, SocketAddr)> {
    let address = address?;
    if !address.ip().is_loopback() {
        tracing::error!(%address, "the dashboard only listens on this computer; not starting it");
        return None;
    }
    let bound = async {
        let listener = tokio::net::TcpListener::bind(address).await?;
        let local = listener.local_addr()?;
        Ok::<_, std::io::Error>((listener, local))
    };
    match bound.await {
        Ok(bound) => Some(bound),
        Err(err) => {
            tracing::error!(
                %address,
                %err,
                "cannot open the dashboard's port; running without the dashboard \
                 (set dashboard_port in control.conf)"
            );
            None
        }
    }
}

/// Runs the control service until `shutdown` resolves.
///
/// # Errors
/// If any part fails to start.
pub async fn serve(
    config: ServeConfig,
    shutdown: impl Future<Output = ()> + Send,
) -> anyhow::Result<()> {
    let recorder = PrometheusBuilder::new().build_recorder();
    let metrics_handle = recorder.handle();
    metrics::set_global_recorder(recorder)
        .map_err(|_| anyhow::anyhow!("a metrics recorder is already installed"))?;

    std::fs::create_dir_all(&config.data_dir)
        .with_context(|| format!("creating {}", config.data_dir.display()))?;
    let (identity, created) = load_identity(&config.data_dir)?;
    let fingerprint = identity.fingerprint();
    tracing::info!(%fingerprint, created, "control identity loaded");

    let db_path = config.data_dir.join("spawn.db");
    let db = Db::open(&db_path).await?;
    db.migrate(migrations())
        .await
        .context("migrating the database")?;
    tracing::info!(path = %db_path.display(), "database ready");
    let db_reachable = Arc::new(AtomicBool::new(true));
    tokio::spawn(watch_database(db.clone(), Arc::clone(&db_reachable)));

    let events = EventBus::new();
    let registry = Registry::new(db.clone(), Arc::new(SystemClock), events.clone());
    let tickets = Tickets::new(db.clone(), Arc::new(SystemClock), events.clone());
    let directory =
        Arc::new(RegistryDirectory::new(registry.clone()).with_tickets(tickets.clone()));
    let advertise = if config.advertise.is_empty() {
        detect_advertise(config.quic_listen)
    } else {
        config.advertise.clone()
    };
    let mut relay_config = RelayConfig::new(config.quic_listen);
    relay_config.relays = config.relays.clone();
    relay_config.codes = config.codes.clone();
    relay_config.addresses.clone_from(&advertise);
    let name = machine_name().unwrap_or_else(|| "Spawn server".to_owned());
    relay_config.server = config.server.then(|| name.clone());
    let mut relay = Relay::bind(&identity, relay_config, Arc::clone(&directory))
        .await
        .context("starting the node relay")?;
    tracing::info!(
        listen = %relay.local_addr()?,
        relays = %config.relays,
        codes = %config.codes,
        ?advertise,
        "node endpoint listening (iroh)"
    );
    let sessions = relay.sessions();
    let revocations = {
        let (events, sessions) = (events.clone(), Arc::clone(&sessions));
        tokio::spawn(async move { disconnect_revoked(&events, sessions).await })
    };
    let seen = tokio::spawn(keep_seen_fresh(
        registry.clone(),
        Arc::clone(&sessions),
        SEEN_FLUSH_INTERVAL,
    ));

    let scheduler = Scheduler::new(
        db.clone(),
        Arc::new(SystemClock),
        events.clone(),
        registry.clone(),
        Arc::clone(&sessions),
        config.data_dir.clone(),
    );
    let lost = scheduler.recover().await.context("recovering jobs")?;
    if lost > 0 {
        tracing::warn!(
            lost,
            "jobs were running when the service stopped; marked lost"
        );
    }
    let purge = {
        let scheduler = scheduler.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(OUTPUT_PURGE_INTERVAL);
            loop {
                tick.tick().await;
                let scheduler = scheduler.clone();
                let removed =
                    tokio::task::spawn_blocking(move || scheduler.purge_output(OUTPUT_RETENTION))
                        .await
                        .unwrap_or(0);
                if removed > 0 {
                    tracing::info!(removed, "old job output deleted");
                }
            }
        })
    };

    let hands = SpawnHands::new(registry.clone(), scheduler.clone(), tickets.clone());
    let chats = Chats::new(
        Assistant::new(Arc::new(hands), db.clone(), Arc::new(SystemClock)),
        Models::new(db.clone(), Arc::new(SystemClock)),
        db.clone(),
        Arc::new(SystemClock),
    );
    chats.recover().await.context("recovering conversations")?;

    let checks: Vec<Arc<dyn ReadinessCheck>> = vec![
        Arc::new(DatabaseReachable(db_reachable)),
        Arc::new(RelayAccepting(relay.accepting())),
    ];
    let join = JoinInfo {
        key: identity.public_key().to_hex(),
        relay: config.relays.hint(),
        addresses: advertise,
        fingerprint: fingerprint.to_string(),
    };
    let mut state = WebState::new(metrics_handle, checks, registry.clone())
        .with_join(join.clone())
        .with_scheduler(scheduler.clone())
        .with_tickets(tickets.clone());
    let mut tunnelled = None;
    let mut carrying = None;
    let dashboard = match bind_dashboard(config.dashboard).await {
        Some((listener, address)) => {
            let setup = tokio::task::spawn_blocking(move || NodeSetupFiles::new(join))
                .await
                .context("reading the node programs")?;
            let setup = Arc::new(setup);
            let new = |calls| {
                Dashboard::new(
                    registry.clone(),
                    scheduler.clone(),
                    address,
                    setup.clone(),
                    calls,
                )
                .with_tickets(tickets.clone())
                .with_assistant(chats.clone())
            };
            let mut dashboard = new(Some((relay.caller(), machine_name().unwrap_or_default())));
            if config.server {
                let number = server_number(&identity.public_key());
                tracing::info!(%number, "server mode: computers and controllers may ask to join");
                dashboard = dashboard.of_server(number.clone(), name.clone());
                // Controllers sign in to one of their own, so that nothing
                // of theirs works at this computer's address, or here.
                let theirs = new(None).of_server(number, name).tunnelled();
                directory.serve_controllers(theirs.clone());
                tunnelled = relay.tunnels().map(|tunnels| (tunnels, theirs));
            } else {
                let uplink = relay.uplink(name, config.data_dir.join(SERVER_CONF));
                let bound = tunnel::bind(config.server_dashboard).await;
                let opens_at = bound.as_ref().map(|(_, address)| *address);
                dashboard = dashboard.with_uplink(uplink.clone(), opens_at);
                uplink.resume();
                carrying = bound.map(|(listener, _)| tokio::spawn(tunnel::carry(listener, uplink)));
            }
            // Only the installed program replaces itself.
            if let Some(source) = config.updates.clone().filter(|_| is_installed_program()) {
                let updates = ControlUpdates::start(source, &config.data_dir, run_setup);
                dashboard = dashboard.with_updates(Arc::new(updates));
            }
            state = state.with_dashboard(dashboard.clone());
            Some((listener, address, dashboard))
        }
        None => None,
    };
    let (app, upkeep) = spawn_orch_web::router(state, &WebConfig::default())?;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(UPKEEP_INTERVAL);
        loop {
            tick.tick().await;
            upkeep.run();
        }
    });

    let (stop, stopped) = watch::channel(());
    let wait = |mut rx: watch::Receiver<()>| async move {
        let _ = rx.changed().await;
    };

    let relay_task = tokio::spawn(relay.run(wait(stopped.clone())));
    let tunnel_task = tunnelled.map(|(tunnels, dashboard)| {
        let app = spawn_orch_web::dashboard_router(dashboard);
        let stopped = wait(stopped.clone());
        tokio::spawn(async move {
            if let Err(err) = tunnel::serve(tunnels, app, stopped).await {
                tracing::error!(%err, "controllers cannot open the dashboard any more");
            }
        })
    });

    let tcp = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("binding {}", config.listen))?;
    let tls = spawn_core::tls::https_server_config(&identity).context("configuring HTTPS")?;
    tracing::info!(listen = %config.listen, %fingerprint, "HTTPS API listening");
    let mut http_task = tokio::spawn(https::serve(tcp, tls, app, wait(stopped.clone())));
    let dashboard_task = dashboard.map(|(listener, address, dashboard)| {
        tracing::info!(%address, "dashboard listening (this computer only)");
        let app = spawn_orch_web::dashboard_router(dashboard);
        tokio::spawn(async move {
            // Pictures of a screen and small messages go at once.
            let listener = listener.tap_io(|stream| {
                let _ = stream.set_nodelay(true);
            });
            let served = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(wait(stopped))
            .await;
            if let Err(err) = served {
                tracing::error!(%err, "the dashboard stopped unexpectedly");
            }
        })
    });

    tokio::select! {
        () = shutdown => {}
        result = &mut http_task => {
            tracing::error!(?result, "HTTP server stopped unexpectedly");
        }
    }
    let _ = stop.send(());
    let _ = tokio::join!(relay_task, http_task);
    if let Some(mut task) = dashboard_task
        && tokio::time::timeout(DASHBOARD_STOP_TIMEOUT, &mut task)
            .await
            .is_err()
    {
        // A browser is still following a page; it reconnects by itself.
        task.abort();
    }
    for task in [tunnel_task, carrying].into_iter().flatten() {
        task.abort();
    }
    seen.abort();
    revocations.abort();
    purge.abort();
    flush_seen(&registry, &sessions).await;
    db.close().await;
    tracing::info!("control service stopped");
    Ok(())
}

/// Resolves on Ctrl-C, or SIGTERM on Unix (systemd stop).
pub async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(%err, "cannot listen for Ctrl-C");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                tracing::error!(%err, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutdown signal received");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_come_from_flags_then_file_then_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let defaults =
            ServeConfig::resolve(Some(dir.path().into()), None, None, vec![], None).unwrap();
        assert_eq!(defaults.listen.to_string(), DEFAULT_LISTEN);
        assert_eq!(defaults.quic_listen.to_string(), DEFAULT_QUIC_LISTEN);
        assert!(
            defaults.advertise.is_empty(),
            "reading the settings detects nothing (the service does, when it starts)"
        );
        assert_eq!(defaults.local_url(), "https://127.0.0.1:8443");
        assert_eq!(
            defaults.dashboard,
            Some("127.0.0.1:8444".parse().unwrap()),
            "the dashboard is on, for this computer only"
        );

        std::fs::write(
            dir.path().join(CONTROL_CONF),
            "listen = 0.0.0.0:9443\nadvertise = 10.0.0.5:4433, ctl:4433\n",
        )
        .unwrap();
        let file = ServeConfig::resolve(Some(dir.path().into()), None, None, vec![], None).unwrap();
        assert_eq!(file.listen.port(), 9443);
        assert_eq!(file.advertise, vec!["10.0.0.5:4433", "ctl:4433"]);
        assert_eq!(file.local_url(), "https://127.0.0.1:9443");

        let flags = ServeConfig::resolve(
            Some(dir.path().into()),
            Some("127.0.0.1:1".parse().unwrap()),
            None,
            vec!["x:1".into()],
            Some(Relays::Disabled),
        )
        .unwrap();
        assert_eq!(flags.relays, Relays::Disabled);
        assert_eq!(defaults.relays, Relays::Public, "public relays by default");
        assert_eq!(flags.listen.port(), 1);
        assert_eq!(flags.advertise, vec!["x:1"]);
    }

    #[test]
    fn the_dashboard_setting_is_a_port_on_this_computer() {
        let dir = tempfile::tempdir().unwrap();
        let resolve = |text: &str| {
            std::fs::write(dir.path().join(CONTROL_CONF), text).unwrap();
            ServeConfig::resolve(Some(dir.path().into()), None, None, vec![], None)
        };
        // Opening the API to other computers never opens the dashboard.
        let config = resolve("listen = 0.0.0.0:8443\ndashboard_port = 9000\n").unwrap();
        assert_eq!(config.dashboard, Some("127.0.0.1:9000".parse().unwrap()));
        assert_eq!(resolve("dashboard_port = 0\n").unwrap().dashboard, None);
        for bad in ["0.0.0.0:8444", "192.168.1.10", "70000", "on"] {
            assert!(
                resolve(&format!("dashboard_port = {bad}\n")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_machine_is_a_server_only_if_its_settings_say_so() {
        let dir = tempfile::tempdir().unwrap();
        let resolve = |text: &str| {
            std::fs::write(dir.path().join(CONTROL_CONF), text).unwrap();
            ServeConfig::resolve(Some(dir.path().into()), None, None, vec![], None)
        };
        assert!(!resolve("").unwrap().server);
        assert!(!resolve("server_mode = off\n").unwrap().server);
        assert!(resolve("server_mode = on\n").unwrap().server);
        assert!(resolve("server_mode = maybe\n").is_err());
        let opens_at = resolve("server_port = 9001\n").unwrap().server_dashboard;
        assert_eq!(opens_at, Some("127.0.0.2:9001".parse().unwrap()));
        assert_eq!(resolve("server_port = 0\n").unwrap().server_dashboard, None);
    }

    #[tokio::test]
    async fn a_dashboard_that_cannot_listen_is_left_out() {
        let taken = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = taken.local_addr().unwrap();
        assert!(bind_dashboard(Some(address)).await.is_none(), "port in use");
        assert!(bind_dashboard(None).await.is_none(), "turned off");
        let everywhere = "0.0.0.0:0".parse().unwrap();
        assert!(
            bind_dashboard(Some(everywhere)).await.is_none(),
            "never on an address other computers can reach"
        );
        let (_listener, address) = bind_dashboard(Some("127.0.0.1:0".parse().unwrap()))
            .await
            .unwrap();
        assert_ne!(address.port(), 0, "the real port is reported");
    }

    #[test]
    fn detected_addresses_carry_the_node_port() {
        let found = detect_advertise("0.0.0.0:4433".parse().unwrap());
        assert!(found.iter().all(|address| address.ends_with(":4433")));
    }

    /// Every module's migrations apply together to a fresh store, twice
    /// (versions are unique across modules and re-running is a no-op).
    #[tokio::test]
    async fn all_module_migrations_apply_to_a_fresh_store() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
        db.migrate(migrations()).await.unwrap();
        db.migrate(migrations()).await.unwrap();
    }
}
