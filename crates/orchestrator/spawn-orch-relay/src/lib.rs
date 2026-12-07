//! Orchestrator relay module: node QUIC sessions (SPAWN.md §3, §6).
//!
//! Every node keeps one outbound connection. The agent opens a bidirectional
//! **control stream** and sends `Hello`; the relay negotiates the protocol
//! version, answers `Welcome`, and then receives heartbeats on that stream.
//! Jobs get their own streams from S4.
//!
//! Interim (S2): any node key that completes the TLS handshake is accepted.
//! From S3 the registry admits only enrolled, active keys (close code
//! `NOT_ENROLLED` otherwise).

mod sessions;

use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use quinn::{Connection, Endpoint, VarInt};
use spawn_core::{
    identity::{Fingerprint, NodeIdentity},
    tls,
};
use spawn_proto::{Digest, NodeToServer, ServerToNode, close, negotiate, read_frame, write_frame};
use tokio::time::timeout;

pub use sessions::{SessionInfo, Sessions};

/// Relay settings.
#[derive(Debug, Clone)]
pub struct RelayConfig {
    /// UDP address to listen on.
    pub listen: SocketAddr,
    /// Time allowed for a new connection to open its control stream and send `Hello`.
    pub hello_timeout: Duration,
}

impl RelayConfig {
    /// Defaults for `listen`.
    #[must_use]
    pub fn new(listen: SocketAddr) -> Self {
        Self {
            listen,
            hello_timeout: Duration::from_secs(10),
        }
    }
}

/// Relay start-up errors.
#[derive(Debug, thiserror::Error)]
pub enum RelayError {
    /// TLS configuration failed.
    #[error(transparent)]
    Tls(#[from] tls::TlsError),
    /// Binding the UDP socket failed.
    #[error("cannot listen on {addr}: {source}")]
    Bind {
        /// Requested address.
        addr: SocketAddr,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
}

/// A bound relay. Call [`Relay::run`] to accept connections.
pub struct Relay {
    endpoint: Endpoint,
    sessions: Arc<Sessions>,
    config: RelayConfig,
    accepting: Arc<AtomicBool>,
}

impl Relay {
    /// Binds the QUIC endpoint. Must be called inside a Tokio runtime.
    ///
    /// # Errors
    /// [`RelayError`] if TLS setup or binding fails.
    pub fn bind(identity: &NodeIdentity, config: RelayConfig) -> Result<Self, RelayError> {
        let server = tls::server_config(identity)?;
        let endpoint =
            Endpoint::server(server, config.listen).map_err(|source| RelayError::Bind {
                addr: config.listen,
                source,
            })?;
        Ok(Self {
            endpoint,
            sessions: Arc::new(Sessions::default()),
            config,
            accepting: Arc::new(AtomicBool::new(true)),
        })
    }

    /// The bound address (useful when listening on port 0).
    ///
    /// # Errors
    /// I/O error from the socket.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    /// Live session table.
    #[must_use]
    pub fn sessions(&self) -> Arc<Sessions> {
        Arc::clone(&self.sessions)
    }

    /// `true` while the relay accepts connections (for `/readyz`).
    #[must_use]
    pub fn accepting(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.accepting)
    }

    /// Accepts connections until `shutdown` resolves, then closes every
    /// connection with [`close::SHUTDOWN`] and waits for them to drain.
    pub async fn run(self, shutdown: impl Future<Output = ()>) {
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                incoming = self.endpoint.accept() => {
                    let Some(incoming) = incoming else { break };
                    let sessions = Arc::clone(&self.sessions);
                    let hello_timeout = self.config.hello_timeout;
                    tokio::spawn(async move {
                        if let Ok(connection) = incoming.await {
                            serve(connection, sessions, hello_timeout).await;
                        } else {
                            reject("handshake");
                        }
                    });
                }
            }
        }
        self.accepting.store(false, Ordering::Relaxed);
        self.endpoint.close(
            VarInt::from_u32(close::SHUTDOWN),
            b"orchestrator shutting down",
        );
        self.endpoint.wait_idle().await;
        tracing::info!("relay stopped");
    }
}

fn reject(reason: &'static str) {
    metrics::counter!("spawn_relay_rejected_total", "reason" => reason).increment(1);
}

fn close_with(connection: &Connection, code: u32, reason: &'static str) {
    reject(reason);
    connection.close(VarInt::from_u32(code), reason.as_bytes());
}

/// Runs one node connection: handshake, then the control-stream loop.
async fn serve(connection: Connection, sessions: Arc<Sessions>, hello_timeout: Duration) {
    let remote = connection.remote_address();
    let Some(public_key) = tls::peer_public_key(&connection) else {
        close_with(&connection, close::PROTOCOL_ERROR, "no client key");
        return;
    };
    let fingerprint = Fingerprint::of(&public_key);

    let Ok(Ok((mut send, mut recv))) = timeout(hello_timeout, connection.accept_bi()).await else {
        close_with(&connection, close::PROTOCOL_ERROR, "no control stream");
        return;
    };
    let Ok(Ok(Some(hello))) =
        timeout(hello_timeout, read_frame::<_, NodeToServer>(&mut recv)).await
    else {
        close_with(&connection, close::PROTOCOL_ERROR, "no hello");
        return;
    };
    let NodeToServer::Hello {
        node_id,
        proto_ver,
        agent_ver,
        os,
        arch,
        hw_fp: _,
    } = hello
    else {
        close_with(
            &connection,
            close::PROTOCOL_ERROR,
            "first message not hello",
        );
        return;
    };
    if negotiate(proto_ver).is_err() {
        tracing::warn!(node = %fingerprint.short(), proto_ver, "unsupported protocol version");
        close_with(
            &connection,
            close::UNSUPPORTED_VERSION,
            "unsupported protocol version",
        );
        return;
    }

    // S3: registry lookup by public key decides admission and the display name.
    let welcome = ServerToNode::Welcome {
        display_name: format!("UNREGISTERED {}", fingerprint.short()),
        policy_digest: Digest::from([0; 32]),
    };
    if write_frame(&mut send, &welcome).await.is_err() {
        reject("welcome failed");
        return;
    }

    let generation = sessions.insert(
        SessionInfo {
            public_key,
            fingerprint,
            node_id,
            agent_ver,
            os,
            arch,
            proto_ver,
            remote,
            connected_at: std::time::SystemTime::now(),
            last_seen: std::time::SystemTime::now(),
            health: None,
        },
        connection.clone(),
    );
    tracing::info!(node = %fingerprint.short(), %remote, "node connected");

    loop {
        match read_frame::<_, NodeToServer>(&mut recv).await {
            Ok(Some(NodeToServer::Heartbeat { health })) => sessions.heartbeat(&public_key, health),
            Ok(Some(_other)) => {
                tracing::debug!(node = %fingerprint.short(), "control message not handled yet");
            }
            Ok(None) => break,
            Err(err) => {
                if connection.close_reason().is_none() {
                    tracing::warn!(node = %fingerprint.short(), %err, "control stream error");
                    close_with(&connection, close::PROTOCOL_ERROR, "control stream error");
                }
                break;
            }
        }
    }

    sessions.remove(&public_key, generation);
    tracing::info!(node = %fingerprint.short(), %remote, "node disconnected");
}
