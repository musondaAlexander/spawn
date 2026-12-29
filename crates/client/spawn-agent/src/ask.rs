//! Being asked for access by a control machine that knows this computer's
//! connect code (`spawn_proto::AskToNode`). HUMAN-EYES PATH.
//!
//! This only carries the conversation. Whether the question is shown, and
//! what the answer is, is up to [`desk`](crate::desk); knowing the code
//! gives no access.

use std::{fmt::Write as _, sync::Arc, time::Duration};

use spawn_core::net::{self, Connection, Endpoint, Incoming, VarInt};
use spawn_proto::{AskToControl, AskToNode, NodeId, RequestId, close, read_frame, write_frame};
use tokio::{
    sync::{Semaphore, mpsc, oneshot},
    time::timeout,
};

use crate::{
    controls::{Control, clean_addresses, clean_name, clean_relay},
    desk::Event,
};

/// Conversations at a time; more are refused before anything is read.
const MAX_CONVERSATIONS: usize = 8;
/// Time allowed for the handshake, the stream and the question.
const OPENING: Duration = Duration::from_secs(10);
/// Time the control machine has to register this computer after `Accepted`.
const JOINING: Duration = Duration::from_secs(60);
/// Time the last answer has to arrive before the connection is closed.
const LINGER: Duration = Duration::from_secs(3);

/// A question for the desk.
#[derive(Debug)]
pub(crate) struct Ask {
    pub id: RequestId,
    /// Who asks; the key is proven, `node_id` is not known yet.
    pub from: Control,
    /// Takes `Ringing` and then one final answer.
    pub answer: mpsc::Sender<AskToControl>,
}

/// Hangs up however the conversation ends.
struct HangUp(Connection);

impl Drop for HangUp {
    fn drop(&mut self) {
        self.0.close(VarInt::from_u32(close::NORMAL), b"");
    }
}

/// A short random request id.
fn new_id() -> Option<RequestId> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).ok()?;
    let mut id = String::from("r_");
    for byte in bytes {
        let _ = write!(id, "{byte:02x}");
    }
    Some(RequestId(id))
}

/// An id a control machine gave this computer: it is stored in a settings
/// file, so nothing but a plain word will do.
pub(crate) fn clean_node_id(id: NodeId) -> Option<NodeId> {
    let plain = (1..=64).contains(&id.0.len())
        && id
            .0
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    plain.then_some(id)
}

/// Answers calls until the endpoint closes.
pub(crate) async fn listen(endpoint: Endpoint, events: mpsc::Sender<Event>) {
    let slots = Arc::new(Semaphore::new(MAX_CONVERSATIONS));
    while let Some(incoming) = endpoint.accept().await {
        let Ok(slot) = Arc::clone(&slots).try_acquire_owned() else {
            incoming.refuse();
            continue;
        };
        let events = events.clone();
        tokio::spawn(async move {
            if converse(incoming, &events).await.is_none() {
                tracing::debug!("a call ended before it was complete");
            }
            drop(slot);
        });
    }
}

/// One conversation. `None` if the other side did not keep to it.
async fn converse(incoming: Incoming, events: &mpsc::Sender<Event>) -> Option<()> {
    let connection = timeout(OPENING, async { incoming.await.ok() })
        .await
        .ok()??;
    let _hang_up = HangUp(connection.clone());
    let (mut send, mut recv) = timeout(OPENING, connection.accept_bi()).await.ok()?.ok()?;
    let first = timeout(OPENING, read_frame::<_, AskToNode>(&mut recv)).await;
    let Ok(Ok(Some(AskToNode::Ask {
        who,
        machine,
        relay,
        addresses,
    }))) = first
    else {
        return None;
    };
    let id = new_id()?;
    let (answer, mut answers) = mpsc::channel(2);
    let ask = Ask {
        id: id.clone(),
        from: Control {
            key: net::peer_key(&connection),
            who: clean_name(&who),
            machine: clean_name(&machine),
            relay: clean_relay(relay),
            addresses: clean_addresses(addresses),
            node_id: NodeId::from(""),
            server: false,
            always: false,
        },
        answer,
    };
    events.send(Event::Ask(ask)).await.ok()?;

    loop {
        let message = tokio::select! {
            message = answers.recv() => message?,
            _ = connection.closed() => {
                let _ = events.send(Event::Withdrawn(id)).await;
                return None;
            }
        };
        let sent = write_frame(&mut send, &message).await;
        match message {
            _ if sent.is_err() => {
                let _ = events.send(Event::Withdrawn(id)).await;
                return None;
            }
            AskToControl::Ringing => {}
            AskToControl::Accepted { .. } => break,
            _ => {
                let _ = send.finish();
                let _ = timeout(LINGER, connection.closed()).await;
                return Some(());
            }
        }
    }

    // Access starts only once the control machine has registered us.
    let joined = match timeout(JOINING, read_frame::<_, AskToNode>(&mut recv)).await {
        Ok(Ok(Some(AskToNode::Joined { node_id }))) => clean_node_id(node_id),
        _ => None,
    };
    let Some(node_id) = joined else {
        let _ = events.send(Event::Withdrawn(id)).await;
        return None;
    };
    let (saved, wait) = oneshot::channel();
    events
        .send(Event::Joined { id, node_id, saved })
        .await
        .ok()?;
    let _ = timeout(LINGER, wait).await;
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_node_ids_are_stored() {
        assert!(clean_node_id(NodeId::from("n_1a2b3c4d")).is_some());
        for bad in ["", "n_1\nkey = 00", "a b", "../x", &"x".repeat(65)] {
            assert!(clean_node_id(NodeId::from(bad)).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn request_ids_do_not_repeat() {
        assert_ne!(new_id().unwrap(), new_id().unwrap());
    }
}
