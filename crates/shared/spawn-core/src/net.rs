//! The node transport (feature `transport`): iroh endpoints. HUMAN-EYES PATH
//! (AGENT.md §3.3): this is the node authentication boundary.
//!
//! Machines are addressed by their ed25519 **public key**, the same key as
//! their [`NodeIdentity`], so fingerprints do not change. iroh tries direct
//! paths (including hole punching through NAT) and falls back to a relay,
//! which forwards end-to-end encrypted QUIC it cannot read. That lets nodes
//! reach a control machine on another network, behind NAT, whose address
//! changes.
//!
//! - **Authentication** is by key on both sides: a dialler names the key it
//!   expects, and the acceptor learns the peer's authenticated key from
//!   [`peer_key`]. The registry decides whether that key may connect.
//! - **Relays:** [`Relays::Public`] uses n0's public relays and key-based
//!   address lookup; [`Relays::Custom`] uses only the given relay servers;
//!   [`Relays::Disabled`] connects only directly (a LAN, or tests).

use std::{fmt, net::SocketAddr, str::FromStr, time::Duration};

pub use iroh::{
    Endpoint, EndpointAddr,
    endpoint::{
        Connection, ConnectionError, Incoming, IncomingAddr, RecvStream, SendStream, VarInt,
    },
};
use iroh::{
    RelayMode, RelayUrl, SecretKey, Watcher as _,
    endpoint::{QuicTransportConfig, presets},
};
use spawn_proto::PublicKeyBytes;

use crate::identity::NodeIdentity;

/// ALPN protocol identifier for protocol v1.
pub const ALPN: &[u8] = b"spawn/1";
/// ALPN for connecting by code: a control machine asks the person at a node
/// (`spawn_proto::AskToNode`).
pub const ASK_ALPN: &[u8] = b"spawn-ask/1";
/// ALPN for joining a server by its number (`spawn_proto::ToServer`).
pub const JOIN_ALPN: &[u8] = b"spawn-join/1";
/// Keep-alive, so NAT bindings stay open between heartbeats.
pub const KEEP_ALIVE: Duration = Duration::from_secs(15);
/// A connection with no traffic for this long is considered dead.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Bytes of one stream that may be on their way. A file moves at most this
/// much in the time a signal goes there and back: the default (1.25 MB)
/// would limit it to 12 MB/s over a line with a delay of 100 ms.
const STREAM_WINDOW: u32 = 8 * 1024 * 1024;

/// Network setup failures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NetError {
    /// A relay setting is not `default`, `disabled` or valid URLs.
    #[error("invalid relay setting: use default, disabled, or https:// relay URLs")]
    Relay,
    /// A control machine key is not 64 hex characters.
    #[error("invalid control machine key (expected 64 hex characters)")]
    Key,
    /// A code directory setting is not `default`, `off` or a URL.
    #[error("invalid code directory: use default, off, or an https:// URL")]
    Directory,
    /// The endpoint could not start.
    #[error("cannot start the network endpoint: {0}")]
    Bind(String),
}

/// Which relay servers to use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Relays {
    /// n0's public relays and key-based address lookup.
    #[default]
    Public,
    /// Only these relay servers (`https://…`).
    Custom(Vec<String>),
    /// No relays: direct connections only.
    Disabled,
}

impl Relays {
    fn urls(urls: &[String]) -> Result<Vec<RelayUrl>, NetError> {
        urls.iter()
            .map(|url| url.parse::<RelayUrl>().map_err(|_| NetError::Relay))
            .collect()
    }

    /// The relay a node should be told about, if not the public default.
    #[must_use]
    pub fn hint(&self) -> Option<String> {
        match self {
            Self::Public => None,
            Self::Custom(urls) => urls.first().cloned(),
            Self::Disabled => Some("disabled".to_owned()),
        }
    }
}

impl FromStr for Relays {
    type Err = NetError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.trim() {
            "" | "default" | "public" => Ok(Self::Public),
            "disabled" | "none" | "off" => Ok(Self::Disabled),
            list => {
                let urls: Vec<String> = list
                    .split(',')
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                    .map(str::to_owned)
                    .collect();
                Self::urls(&urls)?;
                Ok(Self::Custom(urls))
            }
        }
    }
}

impl fmt::Display for Relays {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Public => f.write_str("default"),
            Self::Disabled => f.write_str("disabled"),
            Self::Custom(urls) => f.write_str(&urls.join(", ")),
        }
    }
}

/// Which incoming connections an endpoint takes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Accepts {
    /// None: it only dials.
    #[default]
    Nothing,
    /// Nodes (the control service).
    Nodes,
    /// Nodes, and whoever joins by the server's number (server edition).
    NodesAndJoins,
    /// Control machines asking the person at this node for access.
    Asks,
}

/// How to set up an endpoint.
#[derive(Debug, Clone, Default)]
pub struct NetConfig {
    /// Relay servers.
    pub relays: Relays,
    /// Fixed UDP address to bind (the control service's node port), or an
    /// ephemeral port.
    pub bind: Option<SocketAddr>,
    /// Incoming connections it takes.
    pub accept: Accepts,
}

/// An iroh endpoint for `identity`.
///
/// # Errors
/// [`NetError`] for bad relay URLs or if binding fails.
pub async fn endpoint(identity: &NodeIdentity, config: &NetConfig) -> Result<Endpoint, NetError> {
    let secret = SecretKey::from_bytes(&identity.seed());
    let idle = IDLE_TIMEOUT
        .try_into()
        .map_err(|_| NetError::Bind("idle timeout out of range".into()))?;
    let transport = QuicTransportConfig::builder()
        .keep_alive_interval(KEEP_ALIVE)
        .max_idle_timeout(Some(idle))
        .stream_receive_window(VarInt::from_u32(STREAM_WINDOW))
        .build();
    let mut builder = match &config.relays {
        Relays::Public => Endpoint::builder(presets::N0),
        Relays::Custom(urls) => {
            Endpoint::builder(presets::Minimal).relay_mode(RelayMode::custom(Relays::urls(urls)?))
        }
        Relays::Disabled => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
    };
    builder = builder.secret_key(secret).transport_config(transport);
    match config.accept {
        Accepts::Nothing => {}
        Accepts::Nodes => builder = builder.alpns(vec![ALPN.to_vec()]),
        Accepts::NodesAndJoins => builder = builder.alpns(vec![ALPN.to_vec(), JOIN_ALPN.to_vec()]),
        Accepts::Asks => builder = builder.alpns(vec![ASK_ALPN.to_vec()]),
    }
    if let Some(addr) = config.bind {
        builder = builder
            .bind_addr(addr)
            .map_err(|err| NetError::Bind(err.to_string()))?;
    }
    builder
        .bind()
        .await
        .map_err(|err| NetError::Bind(err.to_string()))
}

/// Whether the endpoint is connected to a relay server, which means it has
/// internet and can be reached. Looks only; causes no traffic.
#[must_use]
pub fn has_relay(endpoint: &Endpoint) -> bool {
    endpoint
        .home_relay_status()
        .get()
        .iter()
        .any(iroh::endpoint::RelayStatus::is_connected)
}

/// The authenticated public key of a connection's peer.
#[must_use]
pub fn peer_key(connection: &Connection) -> PublicKeyBytes {
    PublicKeyBytes::from(*connection.remote_id().as_bytes())
}

/// How a connection currently reaches its peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Straight over UDP (same network, or after hole punching).
    Direct,
    /// Through a relay server.
    Relayed,
}

impl Route {
    /// The route of the connection's selected path, if one is selected yet.
    #[must_use]
    pub fn of(connection: &Connection) -> Option<Self> {
        let paths = connection.paths();
        let selected = paths.iter().find(iroh::endpoint::Path::is_selected)?;
        Some(if selected.is_relay() {
            Self::Relayed
        } else {
            Self::Direct
        })
    }
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Direct => "direct",
            Self::Relayed => "relayed",
        })
    }
}

/// The address to dial for the control machine: its key, an optional relay
/// URL, and direct address hints.
///
/// # Errors
/// [`NetError`] for a key that is not an ed25519 point or a bad relay URL.
pub fn control_addr(
    key: &PublicKeyBytes,
    relay: Option<&str>,
    direct: &[SocketAddr],
) -> Result<EndpointAddr, NetError> {
    let id = iroh::PublicKey::from_bytes(&key.0).map_err(|_| NetError::Key)?;
    let mut addr = EndpointAddr::new(id);
    if let Some(url) = relay.filter(|url| url.starts_with("http")) {
        addr = addr.with_relay_url(url.parse().map_err(|_| NetError::Relay)?);
    }
    for hint in direct {
        addr = addr.with_ip_addr(*hint);
    }
    Ok(addr)
}

/// Parses a control machine key written as 64 hex characters.
///
/// # Errors
/// [`NetError::Key`].
pub fn parse_key(text: &str) -> Result<PublicKeyBytes, NetError> {
    let text = text.trim();
    if text.len() != 64 || !text.is_ascii() {
        return Err(NetError::Key);
    }
    let mut key = [0_u8; 32];
    for (index, byte) in key.iter_mut().enumerate() {
        *byte =
            u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).map_err(|_| NetError::Key)?;
    }
    Ok(PublicKeyBytes::from(key))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn relay_settings_parse() {
        assert_eq!("default".parse(), Ok(Relays::Public));
        assert_eq!("".parse(), Ok(Relays::Public));
        assert_eq!("disabled".parse(), Ok(Relays::Disabled));
        assert_eq!(
            "https://relay.example.com/".parse(),
            Ok(Relays::Custom(vec!["https://relay.example.com/".into()]))
        );
        assert_eq!("not a url".parse::<Relays>(), Err(NetError::Relay));
        assert_eq!(Relays::Disabled.hint().as_deref(), Some("disabled"));
        assert_eq!(Relays::Public.hint(), None);
    }

    #[test]
    fn keys_round_trip_through_hex() {
        let id = NodeIdentity::generate().unwrap();
        assert_eq!(parse_key(&id.public_key().to_hex()), Ok(id.public_key()));
        assert_eq!(parse_key("zz"), Err(NetError::Key));
    }

    /// Two endpoints connect directly by key on loopback, with relays off,
    /// and each side sees the other's identity key.
    #[tokio::test(flavor = "multi_thread")]
    async fn endpoints_connect_by_key_and_authenticate_both_sides() {
        let server_id = NodeIdentity::generate().unwrap();
        let client_id = NodeIdentity::generate().unwrap();
        let server = endpoint(
            &server_id,
            &NetConfig {
                relays: Relays::Disabled,
                bind: Some("127.0.0.1:0".parse().unwrap()),
                accept: Accepts::Nodes,
            },
        )
        .await
        .unwrap();
        let port = server
            .bound_sockets()
            .into_iter()
            .find(SocketAddr::is_ipv4)
            .unwrap()
            .port();
        let client = endpoint(
            &client_id,
            &NetConfig {
                relays: Relays::Disabled,
                ..NetConfig::default()
            },
        )
        .await
        .unwrap();
        let addr = control_addr(
            &server_id.public_key(),
            None,
            &[SocketAddr::from(([127, 0, 0, 1], port))],
        )
        .unwrap();
        let accept = tokio::spawn(async move {
            let connection = server.accept().await.unwrap().await.unwrap();
            let key = peer_key(&connection);
            let (mut send, _recv) = connection.accept_bi().await.unwrap();
            let _ = send.finish();
            tokio::time::sleep(Duration::from_millis(100)).await;
            key
        });
        let connection = tokio::time::timeout(Duration::from_secs(10), client.connect(addr, ALPN))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(peer_key(&connection), server_id.public_key());
        let (mut send, _recv) = connection.open_bi().await.unwrap();
        send.write_all(b"x").await.unwrap();
        assert_eq!(accept.await.unwrap(), client_id.public_key());
    }

    /// The real thing: the node knows only the control machine's key and
    /// finds it through n0's address lookup and public relays.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs internet access: dials through n0's public relays"]
    async fn endpoints_find_each_other_by_key_through_public_relays() {
        let control = NodeIdentity::generate().unwrap();
        let node = NodeIdentity::generate().unwrap();
        let server = endpoint(
            &control,
            &NetConfig {
                relays: Relays::Public,
                bind: None,
                accept: Accepts::Nodes,
            },
        )
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(30), server.online())
            .await
            .expect("control endpoint reached no relay");
        let accept = tokio::spawn({
            let server = server.clone();
            async move {
                let connection = server.accept().await.unwrap().await.unwrap();
                let (mut send, mut recv) = connection.accept_bi().await.unwrap();
                let mut buf = [0_u8; 4];
                recv.read_exact(&mut buf).await.unwrap();
                send.write_all(&buf).await.unwrap();
                send.finish().unwrap();
                connection.closed().await;
            }
        });

        let client = endpoint(&node, &NetConfig::default()).await.unwrap();
        let target = control_addr(&control.public_key(), None, &[]).unwrap();
        let connection =
            tokio::time::timeout(Duration::from_secs(30), client.connect(target, ALPN))
                .await
                .expect("dial timed out")
                .unwrap();
        assert_eq!(peer_key(&connection), control.public_key());
        let (mut send, mut recv) = connection.open_bi().await.unwrap();
        send.write_all(b"ping").await.unwrap();
        send.finish().unwrap();
        let mut buf = [0_u8; 4];
        recv.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        eprintln!("route: {:?}", Route::of(&connection));
        connection.close(VarInt::from_u32(0), b"");
        accept.await.unwrap();
        client.close().await;
        server.close().await;
    }
}
