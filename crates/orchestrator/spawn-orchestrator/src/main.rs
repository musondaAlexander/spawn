//! `spawn-orchestrator`: wiring only; all behaviour lives in `spawn-orch-*` crates.

use std::{net::SocketAddr, time::Duration};

use anyhow::Context;
use clap::Parser;
use metrics_exporter_prometheus::PrometheusBuilder;
use spawn_core::telemetry::{self, LogFormat};
use spawn_orch_web::{WebConfig, WebState};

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

    // Readiness checks are registered here as modules arrive (DB in S3, QUIC in S2).
    let state = WebState::new(metrics_handle, Vec::new());
    let (app, upkeep) = spawn_orch_web::router(state, &WebConfig::default())?;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(UPKEEP_INTERVAL);
        loop {
            tick.tick().await;
            upkeep.run();
        }
    });

    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("binding {}", args.listen))?;
    tracing::info!(listen = %args.listen, "orchestrator listening");

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .context("serving HTTP")?;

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
