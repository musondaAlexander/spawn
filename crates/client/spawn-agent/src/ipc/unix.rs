//! Linux and macOS: a socket only root may use (there is no Spawn window
//! there; `sudo spawn-agent accept` answers in a terminal).

use std::{
    fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt},
};

use spawn_core::ipc::Address;
use tokio::net::{UnixListener, UnixStream};

use super::Caller;

pub(super) type ServerStream = UnixStream;

pub(super) struct Listener(UnixListener);

impl Listener {
    pub(super) fn open(address: &Address) -> io::Result<Self> {
        let path = address.path();
        if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        // Left behind by an agent that was killed.
        match fs::remove_file(path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
        let listener = UnixListener::bind(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(Self(listener))
    }

    pub(super) async fn next(&mut self) -> io::Result<ServerStream> {
        Ok(self.0.accept().await?.0)
    }
}

/// Screens are shown on Windows only so far.
pub(super) fn screen_session() -> Option<u32> {
    None
}

/// Root, or the user the agent itself runs as (an agent run by hand).
pub(super) fn identify(stream: &ServerStream) -> io::Result<Caller> {
    let uid = stream.peer_cred()?.uid();
    let own = stream
        .local_addr()?
        .as_pathname()
        .and_then(|path| fs::metadata(path).ok())
        .map(|meta| meta.uid());
    if uid != 0 && Some(uid) != own {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(Caller {
        session: 0,
        may_accept: true,
        who: uid.to_string(),
    })
}
