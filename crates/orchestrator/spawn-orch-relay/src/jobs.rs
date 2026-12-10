//! Job streams: one server-opened bidirectional QUIC stream per job
//! (SPAWN.md §6). The scheduler sees jobs, not frames: it starts one with
//! [`Sessions::start_exec`], reads [`JobEvent`]s and may cancel it.

use std::time::Duration;

use spawn_core::net::{RecvStream, SendStream};
use spawn_proto::{
    JobId, NodeId, NodeToServer, OutputStream, ServerToNode, Shell, read_frame, write_frame,
};
use tokio::{sync::mpsc, time::timeout};

use crate::sessions::Sessions;

/// Time allowed to open a job stream on a live connection.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// Buffered events per job before the reader waits for the scheduler.
const EVENT_BUFFER: usize = 64;

/// A command to run on a node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecRequest {
    /// Job id (`j_…`), used in every message about it.
    pub job_id: String,
    /// Command line, interpreted by `shell`.
    pub command: String,
    /// Shell to run it with.
    pub shell: Shell,
    /// Working directory (the agent's default if absent).
    pub cwd: Option<String>,
    /// Extra environment variables.
    pub env: Vec<(String, String)>,
    /// The agent kills the command after this many seconds.
    pub timeout_s: u32,
}

/// Something a running job reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobEvent {
    /// A chunk of output (raw bytes, not necessarily UTF-8).
    Output {
        /// stdout or stderr.
        stream: OutputStream,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// The command ended. No events follow.
    Exit {
        /// Exit code (`-1` if killed or unavailable).
        code: i32,
        /// Wall-clock duration on the node.
        duration_ms: u64,
    },
}

/// Why a job could not start or finish.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobError {
    /// The node is not connected.
    #[error("the node is not connected")]
    Offline,
    /// The connection failed or the node broke the job protocol.
    #[error("the connection to the node failed: {0}")]
    Transport(String),
}

/// A running job. Dropping it does not stop the job; call
/// [`JobHandle::cancel`] for that.
pub struct JobHandle {
    job_id: JobId,
    send: SendStream,
    events: mpsc::Receiver<Result<JobEvent, JobError>>,
    cancelled: bool,
}

impl JobHandle {
    /// The next event; `None` after [`JobEvent::Exit`] or an error.
    pub async fn next(&mut self) -> Option<Result<JobEvent, JobError>> {
        self.events.recv().await
    }

    /// Asks the node to kill the command. Its exit still arrives as an event.
    /// Asking twice does nothing more.
    pub async fn cancel(&mut self) {
        if self.cancelled {
            return;
        }
        self.cancelled = true;
        let message = ServerToNode::Cancel {
            job_id: self.job_id.clone(),
        };
        if let Err(err) = write_frame(&mut self.send, &message).await {
            tracing::debug!(job = %self.job_id, %err, "cancel not delivered");
        }
    }
}

/// Reads the node's frames for one job into the event channel. Reading
/// lives in its own task because `read_frame` is not cancel-safe.
async fn read_job(
    job_id: JobId,
    mut recv: RecvStream,
    events: mpsc::Sender<Result<JobEvent, JobError>>,
) {
    let fail = |reason: String| Err(JobError::Transport(reason));
    loop {
        let event = match read_frame::<_, NodeToServer>(&mut recv).await {
            Ok(Some(NodeToServer::JobOutput {
                job_id: id,
                stream,
                bytes,
            })) if id == job_id => Ok(JobEvent::Output { stream, bytes }),
            Ok(Some(NodeToServer::JobExit {
                job_id: id,
                code,
                duration_ms,
            })) if id == job_id => {
                let _ = events.send(Ok(JobEvent::Exit { code, duration_ms })).await;
                return;
            }
            Ok(Some(_)) => fail("unexpected message on a job stream".into()),
            Ok(None) => fail("the node closed the job stream before the command ended".into()),
            Err(err) => fail(err.to_string()),
        };
        let done = event.is_err();
        if events.send(event).await.is_err() || done {
            return;
        }
    }
}

impl Sessions {
    /// Starts a command on a connected node.
    ///
    /// # Errors
    /// [`JobError::Offline`] if the node is not connected,
    /// [`JobError::Transport`] if the stream cannot be opened.
    pub async fn start_exec(
        &self,
        node_id: &NodeId,
        request: ExecRequest,
    ) -> Result<JobHandle, JobError> {
        let connection = self.connection_of(node_id).ok_or(JobError::Offline)?;
        let (mut send, recv) = match timeout(OPEN_TIMEOUT, connection.open_bi()).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(err)) => return Err(JobError::Transport(err.to_string())),
            Err(_) => return Err(JobError::Transport("timed out opening a job stream".into())),
        };
        let job_id = JobId::from(request.job_id);
        let exec = ServerToNode::Exec {
            job_id: job_id.clone(),
            cmd: request.command,
            shell: request.shell,
            cwd: request.cwd,
            env: request.env,
            timeout_s: request.timeout_s,
        };
        write_frame(&mut send, &exec)
            .await
            .map_err(|err| JobError::Transport(err.to_string()))?;
        let (tx, events) = mpsc::channel(EVENT_BUFFER);
        tokio::spawn(read_job(job_id.clone(), recv, tx));
        tracing::debug!(job = %job_id, node = %node_id, "job stream opened");
        Ok(JobHandle {
            job_id,
            send,
            events,
            cancelled: false,
        })
    }
}
