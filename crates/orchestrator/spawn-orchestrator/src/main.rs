//! `spawn-orchestrator`: wiring only; all behaviour lives in `spawn-orch-*` crates.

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
use spawn_orch_relay::{Relay, RelayConfig};
use spawn_orch_web::{ReadinessCheck, WebConfig, WebState};
use tokio::sync::watch;

/// How often rate-limiter and metrics housekeeping runs.
const UPKEEP_INTERVAL: Duration = Duration::from_secs(5);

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

    /// Directory for the orchestrator key and (from S3) the database.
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

    let relay = Relay::bind(&identity, RelayConfig::new(args.quic_listen))
        .context("starting the node relay")?;
    tracing::info!(listen = %relay.local_addr()?, "relay listening (QUIC)");
    tracing::warn!("interim (until S3): any node key that completes the TLS handshake is accepted");

    let checks: Vec<Arc<dyn ReadinessCheck>> = vec![Arc::new(RelayAccepting(relay.accepting()))];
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
