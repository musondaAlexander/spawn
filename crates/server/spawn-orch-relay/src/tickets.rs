//! The streams a node opens to ask for help (`spawn_proto::ToTickets`), one
//! for each request. The [`NodeDirectory`] answers; which node asks comes
//! from the admitted connection, never from the message.

use std::{sync::Arc, time::Duration};

use spawn_core::net::{Connection, RecvStream, SendStream};
use spawn_proto::{NodeId, ToTickets, read_frame, write_frame};
use tokio::time::{sleep, timeout};

use crate::NodeDirectory;

/// Time allowed for one request.
const REQUEST: Duration = Duration::from_secs(10);
/// Requests are taken one by one with this pause, so that a node cannot keep
/// the database busy.
const PAUSE: Duration = Duration::from_millis(100);

/// Answers `node`'s requests until its connection ends.
pub(crate) async fn serve<D: NodeDirectory>(
    connection: Connection,
    node: NodeId,
    directory: Arc<D>,
) {
    while let Ok((send, recv)) = connection.accept_bi().await {
        if timeout(REQUEST, answer(send, recv, &node, &*directory))
            .await
            .is_err()
        {
            tracing::debug!(%node, "a request about tickets took too long");
        }
        sleep(PAUSE).await;
    }
}

async fn answer<D: NodeDirectory>(
    mut send: SendStream,
    mut recv: RecvStream,
    node: &NodeId,
    directory: &D,
) {
    let Ok(Some(asked)) = read_frame::<_, ToTickets>(&mut recv).await else {
        return;
    };
    let answer = directory.ticket(node.clone(), asked).await;
    if write_frame(&mut send, &answer).await.is_ok() {
        let _ = send.finish();
    }
}
