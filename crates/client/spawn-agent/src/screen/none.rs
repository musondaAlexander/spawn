//! Not Windows: the screen cannot be shown yet.

use std::{io, path::Path};

pub(super) fn possible(_program: &Path) -> bool {
    false
}

pub(super) async fn start(_program: &Path) -> io::Result<((), tokio::io::DuplexStream)> {
    Err(io::ErrorKind::Unsupported.into())
}
