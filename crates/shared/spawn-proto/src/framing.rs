//! Length-prefixed framing: `u32` big-endian body length, then a postcard body.
//!
//! The length is checked against [`MAX_FRAME_LEN`] *before* allocating, so a
//! hostile peer cannot make the receiver allocate unbounded memory.

use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Largest accepted frame body (1 MiB). Job output is chunked well below this.
pub const MAX_FRAME_LEN: usize = 1 << 20;

const PREFIX_LEN: usize = 4;

/// Framing and decoding failures.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    /// The frame body exceeds [`MAX_FRAME_LEN`].
    #[error("frame of {len} bytes exceeds the {MAX_FRAME_LEN}-byte limit")]
    TooLarge {
        /// Announced or actual body length.
        len: usize,
    },
    /// The peer closed the stream in the middle of a frame.
    #[error("stream ended in the middle of a frame")]
    Truncated,
    /// The body is not a valid message.
    #[error("malformed message: {0}")]
    Malformed(postcard::Error),
    /// The body decoded but had unexpected trailing bytes.
    #[error("{0} trailing bytes after message")]
    TrailingBytes(usize),
    /// Serialisation failed.
    #[error("cannot encode message: {0}")]
    Encode(postcard::Error),
    /// Transport error.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Encodes `msg` as a complete frame (prefix + body).
///
/// # Errors
/// [`FrameError::Encode`] or [`FrameError::TooLarge`].
pub fn encode<T: Serialize>(msg: &T) -> Result<Vec<u8>, FrameError> {
    let mut frame = vec![0_u8; PREFIX_LEN];
    frame = postcard::to_extend(msg, frame).map_err(FrameError::Encode)?;
    let len = frame.len() - PREFIX_LEN;
    let prefix = u32::try_from(len)
        .ok()
        .filter(|_| len <= MAX_FRAME_LEN)
        .ok_or(FrameError::TooLarge { len })?;
    frame[..PREFIX_LEN].copy_from_slice(&prefix.to_be_bytes());
    Ok(frame)
}

/// Decodes a frame *body* (without prefix). Trailing bytes are rejected.
///
/// # Errors
/// [`FrameError::Malformed`] or [`FrameError::TrailingBytes`].
pub fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, FrameError> {
    let (msg, rest) = postcard::take_from_bytes(body).map_err(FrameError::Malformed)?;
    if rest.is_empty() {
        Ok(msg)
    } else {
        Err(FrameError::TrailingBytes(rest.len()))
    }
}

/// Writes one framed message and flushes.
///
/// # Errors
/// Encoding or transport errors.
pub async fn write_frame<W, T>(writer: &mut W, msg: &T) -> Result<(), FrameError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    writer.write_all(&encode(msg)?).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads one framed message. Returns `Ok(None)` on a clean end of stream
/// (EOF before the first byte of a frame).
///
/// # Errors
/// [`FrameError::Truncated`], [`FrameError::TooLarge`], decoding or transport errors.
pub async fn read_frame<R, T>(reader: &mut R) -> Result<Option<T>, FrameError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    match read_body(reader).await? {
        Some(body) => decode(&body).map(Some),
        None => Ok(None),
    }
}

/// Writes one frame with this body, which is not encoded further.
pub(crate) async fn write_body<W>(writer: &mut W, body: &[u8]) -> Result<(), FrameError>
where
    W: AsyncWrite + Unpin,
{
    let len = body.len();
    let prefix = u32::try_from(len)
        .ok()
        .filter(|_| len <= MAX_FRAME_LEN)
        .ok_or(FrameError::TooLarge { len })?;
    writer.write_all(&prefix.to_be_bytes()).await?;
    writer.write_all(body).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads one frame's body, not decoded; `None` on a clean end of stream.
pub(crate) async fn read_body<R>(reader: &mut R) -> Result<Option<Vec<u8>>, FrameError>
where
    R: AsyncRead + Unpin,
{
    let mut prefix = [0_u8; PREFIX_LEN];
    let mut filled = 0;
    while filled < PREFIX_LEN {
        match reader.read(&mut prefix[filled..]).await? {
            0 if filled == 0 => return Ok(None),
            0 => return Err(FrameError::Truncated),
            n => filled += n,
        }
    }

    let len = usize::try_from(u32::from_be_bytes(prefix)).unwrap_or(usize::MAX);
    if len > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge { len });
    }
    let mut body = vec![0_u8; len];
    reader.read_exact(&mut body).await.map_err(|err| {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            FrameError::Truncated
        } else {
            FrameError::Io(err)
        }
    })?;
    Ok(Some(body))
}
