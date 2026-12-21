//! Asking the person at a computer for access by its connect code
//! (`spawn_proto::AskToNode`): the one conversation the control machine
//! starts. HUMAN-EYES PATH.
//!
//! Finding and calling a computer changes nothing on it: its user has to
//! accept. Dropping the future (or [`Accepted`]) hangs up, which takes the
//! question off their screen.

use std::time::Duration;

use spawn_core::{
    codes::{self, CodeDirectory, FindError},
    identity::connect_code,
    net::{self, Connection, Endpoint, EndpointAddr, RecvStream, SendStream, VarInt},
};
use spawn_proto::{
    Arch, AskToControl, AskToNode, Digest, NodeId, Os, PublicKeyBytes, close, read_frame,
    write_frame,
};
use tokio::time::{sleep, timeout};

/// Time allowed to reach the computer, over all tries.
const DIAL_TIMEOUT: Duration = Duration::from_secs(25);
/// Between tries: a computer that has just started may not be reachable yet.
const DIAL_PAUSE: Duration = Duration::from_secs(1);
/// Time allowed for the first answer (`Ringing` or a refusal).
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// Time allowed for the person. Longer than the node's own limit, so its
/// `NoAnswer` arrives first.
const PERSON_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How long to wait for the node to hang up after `Joined`.
const LINGER: Duration = Duration::from_secs(5);

/// Calls computers by code with the control machine's own key.
#[derive(Debug, Clone)]
pub struct Caller {
    pub(crate) endpoint: Endpoint,
    pub(crate) directory: CodeDirectory,
    /// How an accepted node dials back.
    pub(crate) relay: Option<String>,
    pub(crate) addresses: Vec<String>,
    pub(crate) number: String,
}

/// Who is asking, as the person will read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Introduction {
    /// The technician's user name.
    pub who: String,
    /// This control machine's name.
    pub machine: String,
}

/// How far a call has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskProgress {
    /// The computer was found; calling it.
    Calling,
    /// The question is on its screen.
    Ringing,
}

/// Why a call did not lead to access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AskError {
    /// The code leads nowhere.
    #[error(transparent)]
    Find(#[from] FindError),
    /// The computer exists but does not answer.
    #[error("the computer cannot be reached")]
    Unreachable,
    /// The person said no.
    #[error("the person at the computer declined")]
    Declined,
    /// Nobody answered in time.
    #[error("nobody answered at the computer")]
    NoAnswer,
    /// Nobody is signed in there, or Spawn is not open.
    #[error("nobody is at the computer")]
    NobodyThere,
    /// Another request is on its screen, or there were too many.
    #[error("the computer is busy with another request")]
    Busy,
    /// The connection broke or the computer spoke nonsense.
    #[error("the connection to the computer was lost")]
    Lost,
}

/// A computer whose user accepted. Register it, then tell it with
/// [`Accepted::joined`]; dropping this instead leaves nothing behind there.
#[derive(Debug)]
pub struct Accepted {
    /// Its proven key.
    pub public_key: PublicKeyBytes,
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
    connection: Connection,
    send: SendStream,
}

impl Accepted {
    /// Tells the computer it is registered as `node_id`: it saves this
    /// control machine and connects.
    ///
    /// # Errors
    /// [`AskError::Lost`] if it did not hear it.
    pub async fn joined(mut self, node_id: NodeId) -> Result<(), AskError> {
        write_frame(&mut self.send, &AskToNode::Joined { node_id })
            .await
            .map_err(|_| AskError::Lost)?;
        let _ = self.send.finish();
        // The computer hangs up once it has saved it.
        let _ = timeout(LINGER, self.connection.closed()).await;
        self.connection
            .close(VarInt::from_u32(close::NORMAL), b"joined");
        Ok(())
    }
}

impl Caller {
    /// Whether computers other control machines set up can be found.
    #[must_use]
    pub fn finds_any_computer(&self) -> bool {
        self.directory != CodeDirectory::Off
    }

    /// This control machine's own number: the person sees it with the
    /// question and can compare.
    #[must_use]
    pub fn number(&self) -> &str {
        &self.number
    }

    /// Asks the person at the computer with this code for access. `known`
    /// is its key if the registry has it: then no other computer will do.
    ///
    /// # Errors
    /// [`AskError`].
    pub async fn ask(
        &self,
        code: &str,
        known: Option<PublicKeyBytes>,
        from: Introduction,
        progress: impl Fn(AskProgress) + Send,
    ) -> Result<Accepted, AskError> {
        let found = codes::find(&self.endpoint, &self.directory, code).await;
        let (public_key, addr) = match (known, found) {
            (None, found) => {
                let found = found?;
                (found.key, found.addr)
            }
            (Some(key), Ok(found)) if found.key == key => (key, found.addr),
            // No record, or another computer's: iroh may still know it.
            (Some(key), _) => (
                key,
                net::control_addr(&key, None, &[]).map_err(|_| AskError::Unreachable)?,
            ),
        };
        progress(AskProgress::Calling);
        let connection = timeout(DIAL_TIMEOUT, self.dial(addr))
            .await
            .map_err(|_| AskError::Unreachable)?;
        // Dialling by key proves it, but the check costs nothing.
        if net::peer_key(&connection) != public_key {
            return Err(AskError::Lost);
        }
        let answered = self
            .question(&connection, from, || progress(AskProgress::Ringing))
            .await;
        match answered {
            Ok((
                AskToControl::Accepted {
                    agent_ver,
                    os,
                    arch,
                    hw_fp,
                    hostname,
                },
                send,
            )) => Ok(Accepted {
                public_key,
                agent_ver,
                os,
                arch,
                hw_fp,
                hostname,
                connection,
                send,
            }),
            refused => {
                connection.close(VarInt::from_u32(close::NORMAL), b"");
                Err(match refused {
                    Ok((AskToControl::Declined, _)) => AskError::Declined,
                    Ok((AskToControl::NoAnswer, _)) => AskError::NoAnswer,
                    Ok((AskToControl::NobodyThere, _)) => AskError::NobodyThere,
                    Ok((AskToControl::Busy, _)) => AskError::Busy,
                    Ok(_) => AskError::Lost,
                    Err(err) => err,
                })
            }
        }
    }

    async fn dial(&self, addr: EndpointAddr) -> Connection {
        loop {
            match self.endpoint.connect(addr.clone(), net::ASK_ALPN).await {
                Ok(connection) => return connection,
                Err(err) => tracing::debug!(%err, "cannot call the computer yet"),
            }
            sleep(DIAL_PAUSE).await;
        }
    }

    /// Asks, and returns the final answer.
    async fn question(
        &self,
        connection: &Connection,
        from: Introduction,
        ringing: impl Fn(),
    ) -> Result<(AskToControl, SendStream), AskError> {
        let lost = |_| AskError::Lost;
        let (mut send, mut recv) = connection.open_bi().await.map_err(|_| AskError::Lost)?;
        let ask = AskToNode::Ask {
            who: from.who,
            machine: from.machine,
            relay: self.relay.clone(),
            addresses: self.addresses.clone(),
        };
        write_frame(&mut send, &ask).await.map_err(lost)?;
        let mut answer = next(&mut recv, ANSWER_TIMEOUT).await?;
        while answer == AskToControl::Ringing {
            ringing();
            answer = next(&mut recv, PERSON_TIMEOUT).await?;
        }
        Ok((answer, send))
    }
}

async fn next(recv: &mut RecvStream, limit: Duration) -> Result<AskToControl, AskError> {
    match timeout(limit, read_frame::<_, AskToControl>(recv)).await {
        Ok(Ok(Some(answer))) => Ok(answer),
        Ok(_) => Err(AskError::Lost),
        Err(_) => Err(AskError::NoAnswer),
    }
}

/// The number people see for a control machine.
pub(crate) fn number_of(key: &PublicKeyBytes) -> String {
    connect_code(key)
}
