//! The server's side of joining by its number (`spawn_proto::ToServer`,
//! server edition). HUMAN-EYES PATH.
//!
//! Like the rest of the relay it decides nothing: the [`NodeDirectory`] says
//! who may do what, and is asked again before every sign-in and every
//! tunnelled stream, so removing a controller works at once.

use std::{sync::Arc, time::Duration};

use spawn_core::net::{Connection, RecvStream, SendStream, VarInt};
use spawn_proto::{
    Arch, Digest, FromServer, Os, PublicKeyBytes, ToServer, close, read_frame, write_frame,
};
use tokio::{
    sync::mpsc,
    time::{MissedTickBehavior, interval, timeout},
};

use crate::{EnrollDenied, NodeDirectory};

/// How often a connected controller's standing is looked at again.
const RECHECK: Duration = Duration::from_secs(3);
/// Time the last answer has to arrive before the connection is closed.
const LINGER: Duration = Duration::from_secs(5);

/// What a computer that joins says about itself.
#[derive(Debug, Clone)]
pub struct JoiningNode {
    /// Agent version.
    pub agent_ver: String,
    /// Operating system.
    pub os: Os,
    /// CPU architecture.
    pub arch: Arch,
    /// Hardware fingerprint (all zeros if unknown).
    pub hw_fp: Digest,
    /// Host name.
    pub hostname: String,
}

/// What the server thinks of a controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// It has never asked to join.
    Unknown,
    /// It waits for a person's approval.
    Waiting,
    /// It may work through this server.
    Approved,
    /// It was turned away or removed.
    Removed,
    /// The directory cannot answer right now.
    Unavailable,
}

/// One HTTP connection of an approved controller to the dashboard.
pub type Tunnel = tokio::io::Join<RecvStream, SendStream>;

/// What a connection that joins needs from the relay.
pub(crate) struct Joining<D> {
    pub directory: Arc<D>,
    /// This server's name, as joiners see it.
    pub server: String,
    pub tunnels: mpsc::Sender<Tunnel>,
    pub hello_timeout: Duration,
}

/// Runs one connection. `allowed` is asked before anybody new is
/// registered: the enrolment rate limits.
pub(crate) async fn serve<D: NodeDirectory>(
    connection: Connection,
    key: PublicKeyBytes,
    joining: Joining<D>,
    allowed: impl Fn() -> bool,
) {
    let opened = timeout(joining.hello_timeout, async {
        let (send, mut recv) = connection.accept_bi().await.ok()?;
        let first = read_frame::<_, ToServer>(&mut recv).await.ok()??;
        Some((send, recv, first))
    });
    let Ok(Some((mut send, recv, first))) = opened.await else {
        connection.close(VarInt::from_u32(close::PROTOCOL_ERROR), b"no request");
        return;
    };
    match first {
        ToServer::Client {
            agent_ver,
            os,
            arch,
            hw_fp,
            hostname,
        } => {
            let node = JoiningNode {
                agent_ver,
                os,
                arch,
                hw_fp,
                hostname,
            };
            let answer = if allowed() {
                match joining.directory.join_node(key, node).await {
                    Ok(node_id) => FromServer::Client {
                        node_id,
                        server: joining.server,
                    },
                    Err(EnrollDenied::Refused) => FromServer::Refused,
                    Err(EnrollDenied::Unavailable) => FromServer::Unavailable,
                }
            } else {
                tracing::warn!("too many computers ask to join; one was turned away");
                FromServer::Unavailable
            };
            last(&connection, &mut send, &answer).await;
        }
        ToServer::Controller { who, machine } => {
            let mut standing = joining.directory.controller(key).await;
            if matches!(standing, Standing::Unknown | Standing::Waiting) {
                standing = if standing == Standing::Waiting || allowed() {
                    joining.directory.join_controller(key, who, machine).await
                } else {
                    tracing::warn!("too many controllers ask to join; one was turned away");
                    Standing::Unavailable
                };
            }
            controller(&connection, key, joining, send, recv, standing).await;
        }
        ToServer::SignIn => {
            connection.close(VarInt::from_u32(close::PROTOCOL_ERROR), b"not joined");
        }
    }
}

/// Sends the final answer and lets it arrive.
async fn last(connection: &Connection, send: &mut SendStream, answer: &FromServer) {
    if write_frame(send, answer).await.is_ok() {
        let _ = send.finish();
        let _ = timeout(LINGER, connection.closed()).await;
    }
    connection.close(VarInt::from_u32(close::NORMAL), b"");
}

async fn controller<D: NodeDirectory>(
    connection: &Connection,
    key: PublicKeyBytes,
    joining: Joining<D>,
    mut send: SendStream,
    mut recv: RecvStream,
    mut standing: Standing,
) {
    // Reading a frame may not be interrupted halfway, so it has a task. It
    // ends with the connection.
    let (heard, mut asked) = mpsc::channel(4);
    tokio::spawn(async move {
        while let Ok(Some(message)) = read_frame::<_, ToServer>(&mut recv).await {
            if heard.send(message).await.is_err() {
                return;
            }
        }
    });
    let mut recheck = interval(RECHECK);
    recheck.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut said = None;
    loop {
        if said != Some(standing) {
            let server = joining.server.clone();
            let message = match standing {
                Standing::Waiting => FromServer::Waiting { server },
                Standing::Approved => FromServer::Approved { server },
                Standing::Unknown | Standing::Removed => FromServer::Refused,
                Standing::Unavailable => FromServer::Unavailable,
            };
            if !matches!(standing, Standing::Waiting | Standing::Approved) {
                // Closing also ends the streams this controller has open.
                return last(connection, &mut send, &message).await;
            }
            if write_frame(&mut send, &message).await.is_err() {
                return;
            }
            said = Some(standing);
        }
        tokio::select! {
            _ = recheck.tick() => {
                // A database that is busy for a moment changes nothing.
                match joining.directory.controller(key).await {
                    Standing::Unavailable => {}
                    now => standing = now,
                }
            }
            message = asked.recv() => {
                let Some(ToServer::SignIn) = message else {
                    connection.close(VarInt::from_u32(close::NORMAL), b"");
                    return;
                };
                standing = joining.directory.controller(key).await;
                if standing != Standing::Approved {
                    continue;
                }
                let answer = joining
                    .directory
                    .sign_in(key)
                    .await
                    .map_or(FromServer::Unavailable, |code| FromServer::SignIn { code });
                if write_frame(&mut send, &answer).await.is_err() {
                    return;
                }
            }
            stream = connection.accept_bi() => {
                let Ok((mut to, mut from)) = stream else { return };
                standing = joining.directory.controller(key).await;
                if standing == Standing::Approved {
                    if joining.tunnels.send(tokio::io::join(from, to)).await.is_err() {
                        return;
                    }
                } else {
                    let _ = to.reset(VarInt::from_u32(close::NOT_ENROLLED));
                    let _ = from.stop(VarInt::from_u32(close::NOT_ENROLLED));
                }
            }
        }
    }
}
