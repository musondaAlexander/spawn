//! The server's dashboard on a controller (server edition): a listener on the
//! controller whose connections come out at the server, inside the link that
//! proves both ends' keys. HUMAN-EYES PATH.
//!
//! The controller's end only carries bytes. It listens on **127.0.0.2**, a
//! loopback address like 127.0.0.1 but another *host* to a browser, which
//! would otherwise send the cookie of the controller's own dashboard along
//! to the server. Any program on the controller can connect there; it gets
//! nowhere without signing in, which takes a one-time code that the
//! controller's own dashboard asks for.

use std::{io, net::SocketAddr};

use axum::Router;
use spawn_orch_relay::{Tunnel, Uplink};
use tokio::{net::TcpListener, sync::mpsc};

/// The server's end: serves `app` to the connections of approved
/// controllers until `shutdown`.
///
/// # Errors
/// If the HTTP server fails.
pub async fn serve(
    tunnels: mpsc::Receiver<Tunnel>,
    app: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    axum::serve(Tunnels(tunnels), app)
        .with_graceful_shutdown(shutdown)
        .await
}

struct Tunnels(mpsc::Receiver<Tunnel>);

impl axum::serve::Listener for Tunnels {
    type Io = Tunnel;
    type Addr = ();

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.0.recv().await {
            Some(tunnel) => (tunnel, ()),
            // The relay has stopped, and the service stops with it.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(())
    }
}

/// The controller's end: opens the listener, if this system has the address
/// and the port is free. Joining a server works without it, but its
/// dashboard cannot be opened.
pub async fn bind(address: Option<SocketAddr>) -> Option<(TcpListener, SocketAddr)> {
    let address = address.filter(|address| address.ip().is_loopback())?;
    let bound = async {
        let listener = TcpListener::bind(address).await?;
        let local = listener.local_addr()?;
        Ok::<_, io::Error>((listener, local))
    };
    bound
        .await
        .inspect_err(|err| {
            tracing::error!(
                %address,
                %err,
                "a server's dashboard cannot be opened on this computer \
                 (set server_port in control.conf)"
            );
        })
        .ok()
}

/// Carries connections from `listener` to the server, forever.
pub async fn carry(listener: TcpListener, uplink: Uplink) {
    loop {
        let Ok((mut browser, _)) = listener.accept().await else {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            continue;
        };
        // Small messages, such as a click on a screen, go at once.
        let _ = browser.set_nodelay(true);
        let uplink = uplink.clone();
        tokio::spawn(async move {
            // Not connected: the browser is told by the closed connection.
            let Ok((to, from)) = uplink.open().await else {
                return;
            };
            let mut server = tokio::io::join(from, to);
            let _ = tokio::io::copy_bidirectional(&mut browser, &mut server).await;
        });
    }
}
