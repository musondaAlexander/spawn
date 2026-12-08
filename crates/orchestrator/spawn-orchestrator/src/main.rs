//! `spawn-orchestrator`: wiring only; all behaviour lives in `spawn-orch-*`
//! crates, and the glue between them in this crate's library.

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::Context;
use clap::Parser;
use metrics_exporter_prometheus::PrometheusBuilder;
use spawn_core::{
    identity::NodeIdentity,
    telemetry::{self, LogFormat},
};
use spawn_orch_kernel::{Db, EventBus, SystemClock};
use spawn_orch_registry::Registry;
use spawn_orch_relay::{Relay, RelayConfig};
use spawn_orch_web::{ReadinessCheck, WebConfig, WebState};
use spawn_orchestrator::{
    RegistryDirectory, SEEN_FLUSH_INTERVAL, disconnect_revoked, flush_seen, keep_seen_fresh,
    migrations,
};
use tokio::sync::watch;

/// How often rate-limiter and metrics housekeeping runs.
const UPKEEP_INTERVAL: Duration = Duration::from_secs(5);
/// How often `/readyz` re-checks that the database answers.
const DB_PING_INTERVAL: Duration = Duration::from_secs(5);
/// How long a database ping may take before the check fails.
const DB_PING_TIMEOUT: Duration = Duration::from_secs(2);

/// Spawn orchestrator server.
#[derive(Debug, Parser)]
#[command(name = "spawn-orchestrator", version)]
struct Args {
    /// Address for the HTTP API and probes. Plain HTTP until API TLS lands
    /// (S3): keep it on loopback or behind a TLS-terminating proxy.
    #[arg(long, env = "SPAWN_LISTEN", default_value = "127.0.0.1:8080")]
    listen: SocketAddr,

    /// UDP address for node QUIC connections (mutually authenticated TLS 1.3).
    #[arg(long, env = "SPAWN_QUIC_LISTEN", default_value = "0.0.0.0:4433")]
    quic_listen: SocketAddr,

    /// Directory for the orchestrator key and the database (`spawn.db`).
    #[arg(long, env = "SPAWN_DATA_DIR", default_value = "data")]
    data_dir: PathBuf,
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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    telemetry::init(
        "spawn-orchestrator",
        env!("CARGO_PKG_VERSION"),
        LogFormat::Json,
    )?;

    let recorder = PrometheusBuilder::new().build_recorder();
    let metrics_handle = recorder.handle();
    metrics::set_global_recorder(recorder)
        .map_err(|_| anyhow::anyhow!("a metrics recorder is already installed"))?;

    // Orchestrator identity: agents pin this key's fingerprint at install time.
    let key_file = args.data_dir.join("orchestrator.key");
    let (identity, created) = NodeIdentity::load_or_create(&key_file)
        .with_context(|| format!("loading orchestrator key {}", key_file.display()))?;
    let fingerprint = identity.fingerprint();
    std::fs::write(
        args.data_dir.join("orchestrator.fingerprint"),
        format!("{fingerprint}\n"),
    )
    .context("writing orchestrator.fingerprint")?;
    tracing::info!(%fingerprint, created, "orchestrator identity loaded");

    let db_path = args.data_dir.join("spawn.db");
    let db = Db::open(&db_path).await?;
    db.migrate(migrations())
        .await
        .context("migrating the database")?;
    tracing::info!(path = %db_path.display(), "database ready");
    let db_reachable = Arc::new(AtomicBool::new(true));
    tokio::spawn(watch_database(db.clone(), Arc::clone(&db_reachable)));

    let events = EventBus::new();
    let registry = Registry::new(db.clone(), Arc::new(SystemClock), events.clone());
    let directory = Arc::new(RegistryDirectory::new(registry.clone()));
    let relay = Relay::bind(&identity, RelayConfig::new(args.quic_listen), directory)
        .context("starting the node relay")?;
    tracing::info!(listen = %relay.local_addr()?, "relay listening (QUIC)");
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

    let checks: Vec<Arc<dyn ReadinessCheck>> = vec![
        Arc::new(DatabaseReachable(db_reachable)),
        Arc::new(RelayAccepting(relay.accepting())),
    ];
    let (app, upkeep) =
        spawn_orch_web::router(WebState::new(metrics_handle, checks), &WebConfig::default())?;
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

    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("binding {}", args.listen))?;
    tracing::info!(listen = %args.listen, "HTTP API listening");
    let mut http_task = tokio::spawn(
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(wait(stopped))
        .into_future(),
    );

    tokio::select! {
        () = shutdown_signal() => {}
        result = &mut http_task => {
            tracing::error!(?result, "HTTP server stopped unexpectedly");
        }
    }
    let _ = stop.send(());
    let _ = tokio::join!(relay_task, http_task);
    seen.abort();
    revocations.abort();
    flush_seen(&registry, &sessions).await;
    db.close().await;
    tracing::info!("orchestrator stopped");
    Ok(())
}

/// Resolves on Ctrl-C, or SIGTERM on Unix (systemd stop).
async fn shutdown_signal() {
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
