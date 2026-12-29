//! Joining a server by its number (`spawn_proto::ToServer`). HUMAN-EYES
//! PATH: a server that is joined can run commands here once somebody on it
//! approves this computer.
//!
//! The number itself proves the server's key ([`codes::find_server`]), so no
//! question has to be answered on its behalf. Only an administrator may join
//! one; [`desk`](crate::desk) checks that.

use std::time::Duration;

use spawn_core::{
    codes::{self, FindError},
    net::{self, Endpoint, VarInt},
};
use spawn_proto::{
    Arch, FromServer, NodeId, Os, ToServer, close, ipc::JoinProblem, read_frame, write_frame,
};
use tokio::time::timeout;

use crate::{
    ask::clean_node_id,
    config::AgentConfig,
    controls::{Control, clean_addresses, clean_name, clean_relay},
    host,
};

const CONNECT: Duration = Duration::from_secs(20);
const ANSWER: Duration = Duration::from_secs(15);

/// Registers this computer with the server that has `number`.
pub(crate) async fn join(
    endpoint: Endpoint,
    config: &AgentConfig,
    number: &str,
) -> Result<Control, JoinProblem> {
    let found = codes::find_server(&endpoint, &config.codes, number)
        .await
        .map_err(|err| match err {
            FindError::NotACode => JoinProblem::NotANumber,
            FindError::Unknown => JoinProblem::Unknown,
            FindError::Unreachable => JoinProblem::NoDirectory,
            FindError::Off => JoinProblem::Off,
        })?;
    let relay = found.addr.relay_urls().next().map(ToString::to_string);
    let addresses = found.addr.ip_addrs().map(ToString::to_string).collect();
    let connection = timeout(CONNECT, endpoint.connect(found.addr, net::JOIN_ALPN))
        .await
        .map_err(|_| JoinProblem::Unreachable)?
        .map_err(|err| {
            tracing::info!(%err, "cannot reach the server");
            JoinProblem::Unreachable
        })?;
    // Dialling by key proves it, but the check costs nothing.
    if net::peer_key(&connection) != found.key {
        return Err(JoinProblem::Unreachable);
    }
    let answer = timeout(ANSWER, async {
        let (mut send, mut recv) = connection.open_bi().await.ok()?;
        let hello = ToServer::Client {
            agent_ver: env!("CARGO_PKG_VERSION").to_owned(),
            os: Os::current(),
            arch: Arch::current(),
            hw_fp: host::hardware_fingerprint(),
            hostname: host::hostname(),
        };
        write_frame(&mut send, &hello).await.ok()?;
        read_frame::<_, FromServer>(&mut recv).await.ok()?
    })
    .await
    .ok()
    .flatten();
    connection.close(VarInt::from_u32(close::NORMAL), b"");
    let (node_id, server): (NodeId, String) = match answer {
        Some(FromServer::Client { node_id, server }) => (node_id, server),
        Some(FromServer::Refused) => return Err(JoinProblem::Refused),
        _ => return Err(JoinProblem::Unreachable),
    };
    Ok(Control {
        key: found.key,
        who: clean_name(&server),
        machine: String::new(),
        relay: clean_relay(relay),
        addresses: clean_addresses(addresses),
        node_id: clean_node_id(node_id).ok_or(JoinProblem::Unreachable)?,
        server: true,
        always: false,
    })
}
