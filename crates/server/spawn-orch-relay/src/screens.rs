//! Screen streams: one server-opened stream for each look at a computer's
//! screen (`spawn_proto::screen`). Only carries messages; the person at the
//! computer and its agent decide what is shown.

use std::time::Duration;

use spawn_core::net::{RecvStream, SendStream};
use spawn_proto::{
    NodeId, read_frame,
    screen::{FromScreen, OPENING, ToScreen, write_opening},
    write_frame,
};
use tokio::{sync::mpsc, time::timeout};

use crate::{jobs::JobError, sessions::Sessions};

/// Time allowed to open a stream on a live connection.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// Messages waiting for the viewer. Few: the computer sends the next
/// picture only when an earlier one was shown.
const WAITING: usize = 8;

/// One look at a screen. Dropping it ends it.
pub struct ScreenLine {
    send: SendStream,
    messages: mpsc::Receiver<FromScreen>,
}

impl ScreenLine {
    /// The next message; `None` when the stream has ended. If nothing came
    /// before that, the computer's Spawn is too old for this.
    pub async fn next(&mut self) -> Option<FromScreen> {
        self.messages.recv().await
    }

    /// Sends what the viewer did.
    ///
    /// # Errors
    /// [`JobError::Transport`] if the computer is gone.
    pub async fn say(&mut self, message: &ToScreen) -> Result<(), JobError> {
        write_frame(&mut self.send, message)
            .await
            .map_err(|err| JobError::Transport(err.to_string()))
    }
}

/// Reading may not be interrupted halfway, so it has a task.
async fn read(mut recv: RecvStream, messages: mpsc::Sender<FromScreen>) {
    while let Ok(Some(message)) = read_frame::<_, FromScreen>(&mut recv).await {
        if messages.send(message).await.is_err() {
            return;
        }
    }
}

impl Sessions {
    /// Asks a connected node to show its screen to `who`.
    ///
    /// # Errors
    /// [`JobError::Offline`] if the node is not connected,
    /// [`JobError::Transport`] if the stream cannot be opened.
    pub async fn open_screen(&self, node_id: &NodeId, who: String) -> Result<ScreenLine, JobError> {
        let connection = self.connection_of(node_id).ok_or(JobError::Offline)?;
        let failed = |reason: String| JobError::Transport(reason);
        let (mut send, recv) = timeout(OPEN_TIMEOUT, connection.open_bi())
            .await
            .map_err(|_| failed("timed out opening a screen stream".into()))?
            .map_err(|err| failed(err.to_string()))?;
        write_opening(&mut send, OPENING)
            .await
            .map_err(|err| failed(err.to_string()))?;
        let (tx, messages) = mpsc::channel(WAITING);
        tokio::spawn(read(recv, tx));
        let mut line = ScreenLine { send, messages };
        line.say(&ToScreen::Ask { who }).await?;
        Ok(line)
    }
}
