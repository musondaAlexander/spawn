//! Moving files between the control machine and a node. The **control
//! machine opens a stream** on the node's connection (`spawn/1`) for each
//! file or folder listing. Its first frame is [`OPENING`], then comes one
//! [`ToFiles`], which the node answers with [`FromFiles`].
//!
//! The bytes of a file go as plain frames ([`write_part`]) of at most
//! [`PART`] bytes, then an empty frame and the file's SHA-256
//! ([`write_end`]). A stream that ends without that is a file that was cut
//! off, and whoever receives it throws it away.
//!
//! Like [`crate::screen`], this is apart from the control stream's messages
//! and does not affect [`crate::PROTO_VER`]; its enums are append-only. An
//! agent from before this cannot read the opening and closes the stream.

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::{
    bytes::Digest,
    framing::{self, FrameError},
};

/// First frame of a files stream. As a [`crate::ServerToNode`] it would be
/// variant 115, which does not exist.
pub const OPENING: &[u8] = b"spawn-files/1";

/// Most bytes of a file in one frame.
pub const PART: usize = 256 * 1024;

/// Most entries of a folder that are listed.
pub const MAX_ENTRIES: usize = 5000;

/// Longest path or name, in bytes.
pub const MAX_PATH: usize = 4096;

/// Sent by the control machine, once for each stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToFiles {
    /// What is in a folder.
    List {
        /// Its full path; `None` is the folder that both sides share.
        folder: Option<String>,
    },
    /// Save a file. Its bytes follow once the node is [`FromFiles::Ready`].
    Put {
        /// The folder's full path; `None` is the shared one.
        folder: Option<String>,
        /// The file's name, or its place below the folder with `/` between
        /// the names. Folders on the way are made.
        name: String,
        /// How many bytes follow.
        size: u64,
    },
    /// Send a file.
    Get {
        /// Its full path.
        path: String,
    },
}

/// Sent by the node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromFiles {
    /// The folder that [`ToFiles::List`] named; its entries follow.
    Folder(Folder),
    /// Some of its entries.
    Entries(Vec<Entry>),
    /// Those were all.
    Listed {
        /// There are more than [`MAX_ENTRIES`].
        more: bool,
    },
    /// To [`ToFiles::Put`]: send the bytes. To [`ToFiles::Get`]: they
    /// follow.
    Ready {
        /// The file's name.
        name: String,
        /// Its size.
        size: u64,
    },
    /// The whole file arrived and its SHA-256 is right.
    Saved {
        /// Its full path. The name differs from the one asked for if there
        /// was such a file already: nothing is ever replaced.
        path: String,
    },
    /// It did not work. Nothing follows.
    Refused(FilesProblem),
}

/// A folder on the node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    /// Its full path.
    pub path: String,
    /// The folder it is in; `None` at the top.
    pub parent: Option<String>,
    /// It is the folder that both sides share.
    pub shared: bool,
    /// Where else to look: the drives.
    pub places: Vec<String>,
}

/// Something in a folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Its name.
    pub name: String,
    /// Its full path.
    pub path: String,
    /// A folder, not a file.
    pub folder: bool,
    /// Bytes in the file.
    pub size: u64,
    /// When it was changed (Unix seconds), if that is known.
    pub changed: Option<i64>,
}

/// Why a file was not moved, or a folder not shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilesProblem {
    /// There is no such file or folder.
    NotFound,
    /// The system does not allow it.
    NotAllowed,
    /// Another program has it open.
    InUse,
    /// The disk is full.
    Full,
    /// That name or path cannot be used there.
    BadName,
    /// It is a folder or a device, not a file.
    NotAFile,
    /// It is not a folder.
    NotAFolder,
    /// It holds Spawn's own keys and settings, which nobody gets this way.
    Private,
    /// What arrived is not what was sent; it was thrown away.
    Damaged,
    /// Something else went wrong there.
    Failed,
}

/// What comes next in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// These bytes.
    Bytes(Vec<u8>),
    /// Nothing: this is the SHA-256 of all of it.
    End(Digest),
}

/// Writes one part of a file: at most [`PART`] bytes, and not none.
///
/// # Errors
/// If the stream is gone, or `bytes` is too long or empty.
pub async fn write_part<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
) -> Result<(), FrameError> {
    if bytes.is_empty() || bytes.len() > PART {
        return Err(FrameError::TooLarge { len: bytes.len() });
    }
    framing::write_body(writer, bytes).await
}

/// Says that this was the whole file.
///
/// # Errors
/// If the stream is gone.
pub async fn write_end<W: AsyncWrite + Unpin>(
    writer: &mut W,
    digest: &Digest,
) -> Result<(), FrameError> {
    framing::write_body(writer, &[]).await?;
    framing::write_body(writer, &digest.0).await
}

/// Reads the next part.
///
/// # Errors
/// [`FrameError::Truncated`] if the stream ended before the file did.
pub async fn read_part<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Part, FrameError> {
    let bytes = framing::read_body(reader)
        .await?
        .ok_or(FrameError::Truncated)?;
    if bytes.len() > PART {
        return Err(FrameError::TooLarge { len: bytes.len() });
    }
    if !bytes.is_empty() {
        return Ok(Part::Bytes(bytes));
    }
    let digest = framing::read_body(reader)
        .await?
        .ok_or(FrameError::Truncated)?;
    let digest: [u8; 32] = digest.try_into().map_err(|_| FrameError::Truncated)?;
    Ok(Part::End(Digest::from(digest)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ServerToNode, encode};

    #[tokio::test]
    async fn a_file_arrives_in_parts_and_says_when_it_is_whole() {
        let digest = Digest::from([7; 32]);
        let mut wire = Vec::new();
        write_part(&mut wire, b"one").await.unwrap();
        write_part(&mut wire, b"two").await.unwrap();
        let cut = wire.len();
        write_end(&mut wire, &digest).await.unwrap();

        let mut read = wire.as_slice();
        assert_eq!(
            read_part(&mut read).await.unwrap(),
            Part::Bytes(b"one".to_vec())
        );
        assert_eq!(
            read_part(&mut read).await.unwrap(),
            Part::Bytes(b"two".to_vec())
        );
        assert_eq!(read_part(&mut read).await.unwrap(), Part::End(digest));

        // Cut off anywhere, it never passes for a whole file.
        for end in cut..wire.len() {
            let mut read = &wire[..end];
            read_part(&mut read).await.unwrap();
            read_part(&mut read).await.unwrap();
            assert!(read_part(&mut read).await.is_err(), "cut at {end}");
        }
    }

    #[tokio::test]
    async fn a_part_is_never_empty_or_too_long() {
        let mut wire = Vec::new();
        assert!(write_part(&mut wire, &[]).await.is_err());
        assert!(write_part(&mut wire, &vec![0; PART + 1]).await.is_err());
        assert!(wire.is_empty());
        write_part(&mut wire, &vec![0; PART]).await.unwrap();
    }

    #[test]
    fn an_older_agent_takes_the_opening_for_nothing() {
        assert!(framing::decode::<ServerToNode>(OPENING).is_err());
    }

    #[test]
    fn a_batch_of_the_longest_entries_fits_in_a_frame() {
        let entry = Entry {
            name: "n".repeat(255),
            path: "p".repeat(MAX_PATH),
            folder: false,
            size: u64::MAX,
            changed: Some(i64::MAX),
        };
        assert!(encode(&FromFiles::Entries(vec![entry; 100])).is_ok());
    }
}
