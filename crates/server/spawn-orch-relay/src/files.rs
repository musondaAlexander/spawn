//! File streams: one server-opened stream for each file, or each look into
//! a folder (`spawn_proto::files`). Whatever is received is checked against
//! the sender's SHA-256.

use std::time::Duration;

use sha2::{Digest as _, Sha256};
use spawn_core::net::{RecvStream, SendStream};
use spawn_proto::{
    Digest, FrameError, NodeId,
    files::{
        self, Entry, FilesProblem, Folder, FromFiles, MAX_ENTRIES, PART, Part, ToFiles, read_part,
        write_end, write_part,
    },
    read_frame,
    screen::write_opening,
    write_frame,
};
use tokio::time::timeout;

use crate::sessions::Sessions;

/// Time allowed to open a stream on a live connection.
const OPEN: Duration = Duration::from_secs(10);
/// Time for an answer: a disk may have to wake up, or a large file to be
/// put in its place.
const ANSWER: Duration = Duration::from_secs(60);
/// A file of which nothing moves for this long is given up.
const STALLED: Duration = Duration::from_secs(120);

/// Why a file was not moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FilesError {
    /// The node is not connected.
    #[error("the computer is offline")]
    Offline,
    /// Its agent does not know files yet.
    #[error("the computer needs a newer Spawn")]
    TooOld,
    /// The node said why.
    #[error("the computer refused it: {0:?}")]
    Refused(FilesProblem),
    /// The connection ended before it was done.
    #[error("the connection was lost")]
    Lost,
}

/// What is in a folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    /// The folder.
    pub folder: Folder,
    /// Its entries, folders first.
    pub entries: Vec<Entry>,
    /// There are more, which are not listed.
    pub more: bool,
}

/// The next message, which must be there in time.
async fn answer(recv: &mut RecvStream) -> Result<FromFiles, FilesError> {
    match timeout(ANSWER, read_frame::<_, FromFiles>(recv)).await {
        Ok(Ok(Some(FromFiles::Refused(problem)))) => Err(FilesError::Refused(problem)),
        Ok(Ok(Some(message))) => Ok(message),
        // It hung up without a word: that is what an older agent does.
        Ok(Ok(None)) => Err(FilesError::TooOld),
        Ok(Err(_)) | Err(_) => Err(FilesError::Lost),
    }
}

/// The same, once the node has spoken: now silence is a lost connection.
async fn next_answer(recv: &mut RecvStream) -> Result<FromFiles, FilesError> {
    answer(recv).await.map_err(|err| match err {
        FilesError::TooOld => FilesError::Lost,
        other => other,
    })
}

/// A file on its way to a node. Dropping it before [`Sending::finish`] gives
/// it up, and the node throws away what it has.
pub struct Sending {
    send: SendStream,
    recv: RecvStream,
    hasher: Sha256,
    left: u64,
}

impl Sending {
    /// Sends the next bytes.
    ///
    /// # Errors
    /// [`FilesError`]; more bytes than were announced are
    /// [`FilesProblem::Damaged`].
    pub async fn write(&mut self, bytes: &[u8]) -> Result<(), FilesError> {
        let length = bytes.len() as u64;
        self.left = self
            .left
            .checked_sub(length)
            .ok_or(FilesError::Refused(FilesProblem::Damaged))?;
        for part in bytes.chunks(PART) {
            self.hasher.update(part);
            match timeout(STALLED, write_part(&mut self.send, part)).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return Err(self.why().await),
                Err(_) => return Err(FilesError::Lost),
            }
        }
        Ok(())
    }

    /// The node stopped listening: it may have said why, a full disk for
    /// example.
    async fn why(&mut self) -> FilesError {
        match next_answer(&mut self.recv).await {
            Err(err) => err,
            Ok(_) => FilesError::Lost,
        }
    }

    /// All bytes were written: waits until the node has checked and saved
    /// the file. Returns its path there and its SHA-256.
    ///
    /// # Errors
    /// [`FilesError`]; then there is no such file.
    pub async fn finish(mut self) -> Result<(String, Digest), FilesError> {
        if self.left != 0 {
            return Err(FilesError::Refused(FilesProblem::Damaged));
        }
        let digest = Digest::from(<[u8; 32]>::from(self.hasher.clone().finalize()));
        if write_end(&mut self.send, &digest).await.is_err() {
            return Err(self.why().await);
        }
        match next_answer(&mut self.recv).await? {
            FromFiles::Saved { path } => Ok((path, digest)),
            _ => Err(FilesError::Lost),
        }
    }
}

/// A file on its way from a node.
pub struct Fetching {
    /// Its name.
    pub name: String,
    /// Its size.
    pub size: u64,
    recv: RecvStream,
    hasher: Sha256,
    left: u64,
    digest: Option<Digest>,
}

impl Fetching {
    /// The next bytes; `None` when all of them came and their SHA-256 is
    /// right.
    ///
    /// # Errors
    /// [`FilesError`]; then what came so far is to be thrown away.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, FilesError> {
        if self.digest.is_some() {
            return Ok(None);
        }
        let damaged = FilesError::Refused(FilesProblem::Damaged);
        let part = timeout(STALLED, read_part(&mut self.recv)).await;
        match part.map_err(|_| FilesError::Lost)? {
            Ok(Part::Bytes(bytes)) => {
                self.left = self.left.checked_sub(bytes.len() as u64).ok_or(damaged)?;
                self.hasher.update(&bytes);
                Ok(Some(bytes))
            }
            Ok(Part::End(digest)) => {
                let own = Digest::from(<[u8; 32]>::from(self.hasher.clone().finalize()));
                if self.left != 0 || own != digest {
                    return Err(damaged);
                }
                self.digest = Some(digest);
                Ok(None)
            }
            Err(FrameError::TooLarge { .. }) => Err(damaged),
            Err(_) => Err(FilesError::Lost),
        }
    }

    /// Its SHA-256, once all of it came.
    #[must_use]
    pub fn digest(&self) -> Option<Digest> {
        self.digest
    }
}

impl Sessions {
    /// Opens a files stream and says what for.
    async fn ask_files(
        &self,
        node_id: &NodeId,
        request: &ToFiles,
    ) -> Result<(SendStream, RecvStream), FilesError> {
        let connection = self.connection_of(node_id).ok_or(FilesError::Offline)?;
        let opened = timeout(OPEN, connection.open_bi()).await;
        let (mut send, recv) = opened
            .map_err(|_| FilesError::Lost)?
            .map_err(|_| FilesError::Lost)?;
        // An older agent hangs up on the opening: its silence tells, not a
        // failed write.
        if write_opening(&mut send, files::OPENING).await.is_ok() {
            let _ = write_frame(&mut send, request).await;
        }
        Ok((send, recv))
    }

    /// What is in a folder on a node; `None` is the shared folder.
    ///
    /// # Errors
    /// [`FilesError`].
    pub async fn list_folder(
        &self,
        node_id: &NodeId,
        folder: Option<String>,
    ) -> Result<Listing, FilesError> {
        let request = ToFiles::List { folder };
        let (_send, mut recv) = self.ask_files(node_id, &request).await?;
        let FromFiles::Folder(folder) = answer(&mut recv).await? else {
            return Err(FilesError::Lost);
        };
        let mut entries = Vec::new();
        loop {
            match next_answer(&mut recv).await? {
                FromFiles::Entries(some) if entries.len() < MAX_ENTRIES => entries.extend(some),
                FromFiles::Listed { more } => {
                    return Ok(Listing {
                        folder,
                        entries,
                        more,
                    });
                }
                _ => return Err(FilesError::Lost),
            }
        }
    }

    /// Starts sending a file of `size` bytes to a node.
    ///
    /// # Errors
    /// [`FilesError`]; then nothing was saved.
    pub async fn send_file(
        &self,
        node_id: &NodeId,
        folder: Option<String>,
        name: String,
        size: u64,
    ) -> Result<Sending, FilesError> {
        let request = ToFiles::Put { folder, name, size };
        let (send, mut recv) = self.ask_files(node_id, &request).await?;
        let FromFiles::Ready { .. } = answer(&mut recv).await? else {
            return Err(FilesError::Lost);
        };
        Ok(Sending {
            send,
            recv,
            hasher: Sha256::new(),
            left: size,
        })
    }

    /// Starts fetching a file from a node.
    ///
    /// # Errors
    /// [`FilesError`].
    pub async fn fetch_file(&self, node_id: &NodeId, path: String) -> Result<Fetching, FilesError> {
        let request = ToFiles::Get { path };
        let (_send, mut recv) = self.ask_files(node_id, &request).await?;
        let FromFiles::Ready { name, size } = answer(&mut recv).await? else {
            return Err(FilesError::Lost);
        };
        Ok(Fetching {
            name,
            size,
            recv,
            hasher: Sha256::new(),
            left: size,
            digest: None,
        })
    }
}
