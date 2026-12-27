//! A controller's side of working through a server
//! (`spawn_proto::ToServer`). HUMAN-EYES PATH.
//!
//! The person types the server's number once. The number proves the server's
//! key ([`codes::find_server`]), and from then on that **key** is what is
//! dialled and believed; it is kept in `server.conf` in the data folder. The
//! server only ever learns this controller's name and serves it pages:
//! nothing it sends can run anything here.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use spawn_core::{
    codes::{self, CodeDirectory, FindError},
    conf::Conf,
    net::{self, Connection, Endpoint, RecvStream, SendStream, VarInt},
};
use spawn_proto::{
    FromServer, PublicKeyBytes, SignInCode, ToServer, close, read_frame, write_frame,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::AbortHandle,
    time::{sleep, timeout},
};

const CONNECT: Duration = Duration::from_secs(20);
const ANSWER: Duration = Duration::from_secs(15);
/// Between tries to reach the server, growing up to the longest.
const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// Longest name kept for a server.
const MAX_NAME: usize = 48;

/// How things stand with the server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UplinkStage {
    /// This controller works on its own.
    #[default]
    None,
    /// Looking the number up.
    Looking,
    /// Nothing was joined: the number leads nowhere.
    NotFound(FindError),
    /// Joined, and trying to reach the server.
    Connecting,
    /// Someone on the server has to approve this controller.
    Waiting,
    /// Working through the server.
    Approved,
    /// The server turned this controller away or removed it.
    Refused,
}

/// [`UplinkStage`] with the server it is about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UplinkView {
    /// How things stand.
    pub stage: UplinkStage,
    /// The server's number, as it was typed.
    pub number: String,
    /// The server's own name (a claim), once heard.
    pub server: String,
}

/// Why something could not be done through the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UplinkError {
    /// Not a server's number.
    #[error("a server's number has 20 digits")]
    NotANumber,
    /// Not connected to a server that approved this controller.
    #[error("the server is not connected")]
    NotConnected,
    /// The settings file could not be changed.
    #[error("the settings could not be saved")]
    Store,
}

/// The server this controller belongs to, as kept on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Membership {
    key: PublicKeyBytes,
    number: String,
    server: String,
    who: String,
}

impl Membership {
    fn load(file: &Path) -> Option<Self> {
        let conf = Conf::load(file).ok()??;
        Some(Self {
            key: net::parse_key(conf.get("key")?).ok()?,
            number: conf.get("number")?.to_owned(),
            server: conf.get("name").unwrap_or_default().to_owned(),
            who: conf.get("who").unwrap_or_default().to_owned(),
        })
    }

    fn save(&self, file: &Path) -> io::Result<()> {
        fs::write(
            file,
            Conf::render(
                "The server this Spawn Control works through. Leave it from the dashboard.",
                &[
                    ("key", &self.key.to_hex()),
                    ("number", &self.number),
                    ("name", &self.server),
                    ("who", &self.who),
                ],
            ),
        )
    }
}

#[derive(Default)]
struct State {
    view: UplinkView,
    /// The approved connection, and where to ask for a sign-in.
    live: Option<Live>,
    task: Option<AbortHandle>,
    /// Tells a task that was replaced from the current one.
    run: u64,
}

#[derive(Clone)]
struct Live {
    connection: Connection,
    ask: mpsc::Sender<oneshot::Sender<SignInCode>>,
}

struct Inner {
    endpoint: Endpoint,
    directory: CodeDirectory,
    machine: String,
    file: PathBuf,
    state: Mutex<State>,
}

/// The link to the server. Cheap to clone.
#[derive(Clone)]
pub struct Uplink(Arc<Inner>);

/// Letters a name may have on screen, and not too many.
fn clean(name: &str) -> String {
    let visible: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(*c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}'))
        .collect();
    visible.trim().chars().take(MAX_NAME).collect()
}

/// Closes the connection however its task ends, also when it is aborted.
struct HangUp(Connection);

impl Drop for HangUp {
    fn drop(&mut self) {
        self.0.close(VarInt::from_u32(close::NORMAL), b"");
    }
}

impl Uplink {
    pub(crate) fn new(
        endpoint: Endpoint,
        directory: CodeDirectory,
        machine: String,
        file: PathBuf,
    ) -> Self {
        Self(Arc::new(Inner {
            endpoint,
            directory,
            machine,
            file,
            state: Mutex::default(),
        }))
    }

    fn with<T>(&self, work: impl FnOnce(&mut State) -> T) -> T {
        work(&mut self.0.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// How things stand.
    #[must_use]
    pub fn view(&self) -> UplinkView {
        self.with(|state| state.view.clone())
    }

    /// Connects to the server joined earlier, if there is one. Must be
    /// called inside a Tokio runtime, like the methods below.
    pub fn resume(&self) {
        if let Some(member) = Membership::load(&self.0.file) {
            self.replace(
                UplinkView {
                    stage: UplinkStage::Connecting,
                    number: member.number.clone(),
                    server: member.server.clone(),
                },
                |uplink, run| async move { uplink.stay(run, member).await },
            );
        }
    }

    /// Joins the server with this number in the background; [`Uplink::view`]
    /// says how it goes. Leaves a server joined before.
    ///
    /// # Errors
    /// [`UplinkError::NotANumber`], or `Store`.
    pub fn join(&self, number: &str, who: &str) -> Result<(), UplinkError> {
        if codes::server_digits(number).is_none() {
            return Err(UplinkError::NotANumber);
        }
        self.leave()?;
        let (number, who) = (number.trim().to_owned(), who.to_owned());
        let view = UplinkView {
            stage: UplinkStage::Looking,
            number: number.clone(),
            server: String::new(),
        };
        self.replace(view, |uplink, run| async move {
            let inner = &uplink.0;
            match codes::find_server(&inner.endpoint, &inner.directory, &number).await {
                Ok(found) => {
                    let member = Membership {
                        key: found.key,
                        number,
                        server: String::new(),
                        who,
                    };
                    let kept =
                        uplink.with(|state| {
                            // Not if the person left in the meantime.
                            state.run == run && member.save(&uplink.0.file).inspect_err(|err| {
                            tracing::error!(%err, "cannot save which server was joined");
                        }).is_ok()
                        });
                    if kept {
                        uplink.stay(run, member).await;
                    }
                }
                Err(err) => uplink.show(run, UplinkStage::NotFound(err)),
            }
        });
        Ok(())
    }

    /// Leaves the server and forgets it.
    ///
    /// # Errors
    /// [`UplinkError::Store`] if it cannot be forgotten; the link is closed
    /// all the same.
    pub fn leave(&self) -> Result<(), UplinkError> {
        self.with(|state| {
            state.run += 1;
            state.view = UplinkView::default();
            state.live = None;
            if let Some(task) = state.task.take() {
                task.abort();
            }
            match fs::remove_file(&self.0.file) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => {
                    tracing::error!(%err, "cannot forget the server");
                    Err(UplinkError::Store)
                }
                _ => Ok(()),
            }
        })
    }

    /// A one-time code that signs a browser in to the server's dashboard,
    /// over [`Uplink::open`].
    ///
    /// # Errors
    /// [`UplinkError::NotConnected`].
    pub async fn sign_in(&self) -> Result<SignInCode, UplinkError> {
        let live = self.live()?;
        let (answer, answered) = oneshot::channel();
        live.ask
            .send(answer)
            .await
            .map_err(|_| UplinkError::NotConnected)?;
        timeout(ANSWER, answered)
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(UplinkError::NotConnected)
    }

    /// A new stream to the server's dashboard, for one HTTP connection.
    ///
    /// # Errors
    /// [`UplinkError::NotConnected`].
    pub async fn open(&self) -> Result<(SendStream, RecvStream), UplinkError> {
        self.live()?
            .connection
            .open_bi()
            .await
            .map_err(|_| UplinkError::NotConnected)
    }

    fn live(&self) -> Result<Live, UplinkError> {
        self.with(|state| state.live.clone())
            .ok_or(UplinkError::NotConnected)
    }

    fn replace<F>(&self, view: UplinkView, work: impl FnOnce(Self, u64) -> F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let run = self.with(|state| {
            state.run += 1;
            state.view = view;
            state.live = None;
            if let Some(task) = state.task.take() {
                task.abort();
            }
            state.run
        });
        let task = tokio::spawn(work(self.clone(), run)).abort_handle();
        self.with(|state| {
            if state.run == run {
                state.task = Some(task);
            } else {
                task.abort();
            }
        });
    }

    fn show(&self, run: u64, stage: UplinkStage) {
        self.with(|state| {
            if state.run == run {
                if stage != UplinkStage::Approved {
                    state.live = None;
                }
                state.view.stage = stage;
            }
        });
    }

    /// Stays connected until the server refuses this controller.
    async fn stay(self, run: u64, mut member: Membership) {
        let mut pause = RETRY_MIN;
        loop {
            self.show(run, UplinkStage::Connecting);
            let (heard, refused) = self.session(run, &mut member).await;
            if refused {
                tracing::warn!("the server refuses this controller");
                self.show(run, UplinkStage::Refused);
                return;
            }
            pause = if heard {
                RETRY_MIN
            } else {
                (pause * 2).min(RETRY_MAX)
            };
            self.show(run, UplinkStage::Connecting);
            sleep(pause).await;
        }
    }

    /// One connection: whether the server was heard, and whether it refused.
    async fn session(&self, run: u64, member: &mut Membership) -> (bool, bool) {
        let Some((connection, mut send, mut recv)) = self.dial(member).await else {
            return (false, false);
        };
        let _hang_up = HangUp(connection.clone());
        let hello = ToServer::Controller {
            who: member.who.clone(),
            machine: self.0.machine.clone(),
        };
        if write_frame(&mut send, &hello).await.is_err() {
            return (false, false);
        }
        // Reading a frame may not be interrupted halfway, so it has a task.
        let (hears, mut said) = mpsc::channel(4);
        tokio::spawn(async move {
            while let Ok(Some(message)) = read_frame::<_, FromServer>(&mut recv).await {
                if hears.send(message).await.is_err() {
                    return;
                }
            }
        });
        let (ask, mut asks) = mpsc::channel::<oneshot::Sender<SignInCode>>(4);
        let mut waiting: std::collections::VecDeque<oneshot::Sender<SignInCode>> =
            std::collections::VecDeque::new();
        let mut heard = false;
        loop {
            tokio::select! {
                message = said.recv() => {
                    let (stage, server) = match message {
                        Some(FromServer::Waiting { server }) => (UplinkStage::Waiting, server),
                        Some(FromServer::Approved { server }) => (UplinkStage::Approved, server),
                        Some(FromServer::SignIn { code }) => {
                            if let Some(answer) = waiting.pop_front() {
                                let _ = answer.send(code);
                            }
                            continue;
                        }
                        Some(FromServer::Refused) => return (true, true),
                        Some(FromServer::Client { .. } | FromServer::Unavailable) | None => {
                            return (heard, false);
                        }
                    };
                    heard = true;
                    let server = clean(&server);
                    self.with(|state| {
                        if state.run != run {
                            return;
                        }
                        if member.server != server {
                            member.server = server;
                            if let Err(err) = member.save(&self.0.file) {
                                tracing::warn!(%err, "cannot save the server's name");
                            }
                        }
                        state.view.server.clone_from(&member.server);
                        state.live = (stage == UplinkStage::Approved).then(|| Live {
                            connection: connection.clone(),
                            ask: ask.clone(),
                        });
                        state.view.stage = stage;
                    });
                }
                Some(answer) = asks.recv() => {
                    if write_frame(&mut send, &ToServer::SignIn).await.is_err() {
                        return (heard, false);
                    }
                    waiting.push_back(answer);
                }
            }
        }
    }

    async fn dial(&self, member: &Membership) -> Option<(Connection, SendStream, RecvStream)> {
        let inner = &self.0;
        // Its number leads to its addresses now. The key was settled when it
        // was joined: a record naming another one is ignored.
        let addr = match codes::find_server(&inner.endpoint, &inner.directory, &member.number).await
        {
            Ok(found) if found.key == member.key => found.addr,
            _ => net::control_addr(&member.key, None, &[]).ok()?,
        };
        let connection = timeout(CONNECT, inner.endpoint.connect(addr, net::JOIN_ALPN))
            .await
            .ok()?
            .inspect_err(|err| tracing::debug!(%err, "cannot reach the server"))
            .ok()?;
        if net::peer_key(&connection) != member.key {
            return None;
        }
        let (send, recv) = timeout(ANSWER, connection.open_bi()).await.ok()?.ok()?;
        Some((connection, send, recv))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_membership_survives_a_restart_and_damage_joins_nobody() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("server.conf");
        assert_eq!(Membership::load(&file), None);
        let member = Membership {
            key: PublicKeyBytes::from([7; 32]),
            number: "4821 0937 5516 2240 7713".into(),
            server: "OFFICE".into(),
            who: "alex".into(),
        };
        member.save(&file).unwrap();
        assert_eq!(Membership::load(&file), Some(member));
        fs::write(&file, "key = zz\nnumber = 1\n").unwrap();
        assert_eq!(Membership::load(&file), None);
    }

    #[test]
    fn a_servers_name_is_harmless() {
        assert_eq!(clean(" OFF\u{202E}ICE\nkey = 1 "), "OFFICEkey = 1");
        assert_eq!(clean(&"x".repeat(500)).len(), MAX_NAME);
    }
}
