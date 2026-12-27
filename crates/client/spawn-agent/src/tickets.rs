//! Asking whoever looks after this computer for help
//! (`spawn_proto::ToTickets`), over the connection there already is.

use std::time::Duration;

use spawn_core::net::Connection;
use spawn_proto::{FromTickets, Ticket, TicketProblem, ToTickets, read_frame, write_frame};
use tokio::time::timeout;

/// Time allowed for the answer. A control machine from before tickets never
/// gives one.
const ANSWER: Duration = Duration::from_secs(12);

/// The live connection to a control machine, to open streams on.
#[derive(Debug, Clone)]
pub(crate) struct Line(pub Connection);

impl PartialEq for Line {
    fn eq(&self, other: &Self) -> bool {
        self.0.stable_id() == other.0.stable_id()
    }
}

impl Eq for Line {}

/// One request; the answer is this computer's tickets as they are then.
pub(crate) async fn ask(line: &Line, request: &ToTickets) -> Result<Vec<Ticket>, TicketProblem> {
    let answer = timeout(ANSWER, async {
        let (mut send, mut recv) = line.0.open_bi().await.ok()?;
        write_frame(&mut send, request).await.ok()?;
        let _ = send.finish();
        read_frame::<_, FromTickets>(&mut recv).await.ok()?
    });
    match answer.await {
        Ok(Some(FromTickets::Tickets(tickets))) => Ok(tickets),
        Ok(Some(FromTickets::Refused(problem))) => Err(problem),
        // The connection broke.
        Ok(None) => Err(TicketProblem::NotConnected),
        Err(_) => Err(TicketProblem::TooOld),
    }
}
