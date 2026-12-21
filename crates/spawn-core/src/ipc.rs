//! The agent's local channel (feature `ipc`): where it is, and how a window
//! or terminal connects to it. The agent's side is in `spawn-agent`, which
//! decides what each caller may do.

use std::{io, path::PathBuf};

use tokio::io::{AsyncRead, AsyncWrite};

/// The address of an agent's local channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address(PathBuf);

impl Address {
    /// The installed agent's.
    #[must_use]
    pub fn installed() -> Self {
        Self(PathBuf::from(if cfg!(windows) {
            r"\\.\pipe\SpawnAgent"
        } else {
            "/run/spawn/agent.sock"
        }))
    }

    /// Another one, for tests and agents run by hand: a pipe name on
    /// Windows, a socket path elsewhere.
    #[must_use]
    pub fn custom(name: &str) -> Self {
        if cfg!(windows) && !name.starts_with(r"\\.\pipe\") {
            Self(PathBuf::from(format!(r"\\.\pipe\{name}")))
        } else {
            Self(PathBuf::from(name))
        }
    }

    /// The pipe name or socket path.
    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}

/// A connection to the agent.
pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// Connects to the agent at `address`.
///
/// # Errors
/// If no agent is listening there.
// Async on every platform, although only Unix waits.
#[allow(clippy::unused_async, reason = "one signature for both platforms")]
pub async fn connect(address: &Address) -> io::Result<Box<dyn Stream>> {
    #[cfg(windows)]
    {
        use std::time::Duration;
        /// `ERROR_PIPE_BUSY`: every instance is taken for a moment.
        const PIPE_BUSY: i32 = 231;
        let mut tries = 0;
        loop {
            match open(address.path()) {
                Ok(pipe) => return Ok(Box::new(pipe)),
                Err(err) if err.raw_os_error() == Some(PIPE_BUSY) && tries < 20 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(err) => return Err(err),
            }
        }
    }
    #[cfg(unix)]
    {
        Ok(Box::new(
            tokio::net::UnixStream::connect(address.path()).await?,
        ))
    }
}

/// Opens the client end of a pipe with only the rights it needs. Tokio's own
/// `ClientOptions` also asks for the right to create server ends, which the
/// agent gives to nobody else.
#[cfg(windows)]
fn open(path: &std::path::Path) -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use std::os::windows::{fs::OpenOptionsExt, io::IntoRawHandle};
    /// `FILE_GENERIC_READ | FILE_WRITE_DATA | FILE_WRITE_ATTRIBUTES`.
    const ACCESS: u32 = 0x0012_018B;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    /// The agent may see who we are, not act in our name.
    const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
    let pipe = std::fs::OpenOptions::new()
        .access_mode(ACCESS)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(path)?;
    // SAFETY: `into_raw_handle` hands over an open handle nothing else owns,
    // to a named pipe opened for overlapped I/O, as required.
    #[allow(unsafe_code, reason = "tokio has no safe way to adopt a pipe handle")]
    unsafe {
        tokio::net::windows::named_pipe::NamedPipeClient::from_raw_handle(pipe.into_raw_handle())
    }
}
