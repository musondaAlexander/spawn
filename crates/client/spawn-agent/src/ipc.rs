//! The agent's side of the local channel (`spawn_core::ipc`): lets the Spawn
//! window of the person at this computer in, and finds out who they are.
//! HUMAN-EYES PATH: who may give access hangs on [`Caller::may_accept`].

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use spawn_core::ipc::Address;
use spawn_proto::{
    ipc::{AgentToWindow, IPC_VER, WindowToAgent},
    read_frame, write_frame,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{Semaphore, mpsc},
    time::{sleep, timeout},
};

use crate::desk::Event;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

/// Programs connected at a time; more are turned away.
const MAX_CLIENTS: usize = 48;
/// Time allowed for the first message.
const HELLO_TIME: Duration = Duration::from_secs(5);
/// Before trying again when the channel cannot be opened.
const RETRY: Duration = Duration::from_secs(20);
/// Messages waiting for one window; a window further behind is closed.
const QUEUE: usize = 32;

/// Who is at the other end, from the operating system (never from what the
/// program says).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Caller {
    /// An administrator of this computer: may give access.
    pub may_accept: bool,
    /// The person and their session, to tell windows of one person from
    /// another's.
    pub who: String,
    /// The session they are signed in to (0 where there are none), to tell
    /// who is in front of the screen.
    pub session: u32,
}

/// The session at the monitor, if this system has such a thing.
pub(crate) fn screen_session() -> Option<u32> {
    platform::screen_session()
}
#[cfg(windows)]
pub(crate) use windows::{own_session, private_pipe};

/// Serves the channel for as long as the agent runs. Failing to open it is
/// not fatal: support that has access already must keep working.
pub(crate) async fn serve(address: Address, events: mpsc::Sender<Event>) {
    let slots = Arc::new(Semaphore::new(MAX_CLIENTS));
    loop {
        let Err(err) = accept_all(&address, &events, &slots).await;
        tracing::error!(
            %err,
            channel = %address.path().display(),
            "the Spawn window cannot reach the agent; trying again"
        );
        sleep(RETRY).await;
    }
}

async fn accept_all(
    address: &Address,
    events: &mpsc::Sender<Event>,
    slots: &Arc<Semaphore>,
) -> io::Result<std::convert::Infallible> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let mut listener = platform::Listener::open(address)?;
    loop {
        let stream = listener.next().await?;
        let Ok(slot) = Arc::clone(slots).try_acquire_owned() else {
            tracing::warn!("too many windows are open; one was turned away");
            continue;
        };
        let events = events.clone();
        let client = NEXT.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(async move {
            if let Err(err) = client_session(stream, client, &events).await {
                tracing::debug!(%err, "a window was turned away");
            }
            let _ = events.send(Event::Closed(client)).await;
            drop(slot);
        });
    }
}

/// One window, from its first message until it closes.
async fn client_session(
    mut stream: platform::ServerStream,
    client: u64,
    events: &mpsc::Sender<Event>,
) -> io::Result<()> {
    let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_owned());
    let hello = timeout(HELLO_TIME, read_frame::<_, WindowToAgent>(&mut stream))
        .await
        .map_err(|_| bad("no greeting"))?;
    let Ok(Some(WindowToAgent::Hello { ipc_ver, kind })) = hello else {
        return Err(bad("not a greeting"));
    };
    if ipc_ver != IPC_VER {
        let _ = write_frame(&mut stream, &AgentToWindow::Outdated).await;
        return Ok(());
    }
    let caller = platform::identify(&stream)?;
    let (read, write) = tokio::io::split(stream);
    let (out, outbox) = mpsc::channel(QUEUE);
    let opened = Event::Opened {
        client,
        kind,
        caller,
        out,
    };
    if events.send(opened).await.is_err() {
        return Ok(());
    }
    // Whichever ends first ends both: the window closed, or the desk is done
    // with it.
    tokio::select! {
        () = hear(read, client, events) => {}
        () = tell(write, outbox) => {}
    }
    Ok(())
}

async fn hear(mut read: impl AsyncRead + Unpin, client: u64, events: &mpsc::Sender<Event>) {
    while let Ok(Some(message)) = read_frame::<_, WindowToAgent>(&mut read).await {
        if events.send(Event::Said(client, message)).await.is_err() {
            return;
        }
    }
}

async fn tell(mut write: impl AsyncWrite + Unpin, mut outbox: mpsc::Receiver<AgentToWindow>) {
    while let Some(message) = outbox.recv().await {
        if write_frame(&mut write, &message).await.is_err() {
            return;
        }
    }
}
