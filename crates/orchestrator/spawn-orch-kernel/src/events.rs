//! In-process domain event bus (AGENT.md §1.6: significant domain actions
//! emit events from day one, even before anything consumes them).
//!
//! Modules publish **after** the transaction that made the change commits,
//! so subscribers only ever see committed state. Every event is also logged
//! and counted (`spawn_domain_events_total{kind}`), so the stream is visible
//! without a subscriber. Events carry identifiers only, never secrets.

use tokio::sync::broadcast;

use crate::clock::Timestamp;

/// How many unread events a slow subscriber may fall behind before it starts
/// missing them (it then sees `RecvError::Lagged`).
const CAPACITY: usize = 1024;

/// Something significant happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainEvent {
    /// Dotted event name owned by the publishing module, e.g. `node.enrolled`.
    pub kind: &'static str,
    /// The affected entity's id, e.g. `n_7f3a9c21`.
    pub subject: String,
    /// Who caused it: a user id, a node id, or `system`.
    pub actor: String,
    /// When it happened.
    pub at: Timestamp,
}

/// Broadcast bus for [`DomainEvent`]s. Cheap to clone; clones share subscribers.
#[derive(Debug, Clone)]
pub struct EventBus {
    tx: broadcast::Sender<DomainEvent>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    /// A bus with no subscribers.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tx: broadcast::channel(CAPACITY).0,
        }
    }

    /// Publishes an event: logs it, counts it and delivers it to subscribers.
    pub fn publish(&self, event: DomainEvent) {
        tracing::info!(
            event = event.kind,
            subject = %event.subject,
            actor = %event.actor,
            at = event.at.0,
            "domain event"
        );
        metrics::counter!("spawn_domain_events_total", "kind" => event.kind).increment(1);
        // No subscriber is not an error: recording is the point (AGENT §1.6).
        let _ = self.tx.send(event);
    }

    /// Receives every event published from now on.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<DomainEvent> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn subscribers_receive_published_events() {
        let bus = EventBus::new();
        bus.publish(DomainEvent {
            kind: "test.unheard",
            subject: "x".into(),
            actor: "system".into(),
            at: Timestamp(1),
        });
        let mut rx = bus.subscribe();
        let event = DomainEvent {
            kind: "node.enrolled",
            subject: "n_7f3a9c21".into(),
            actor: "n_7f3a9c21".into(),
            at: Timestamp(2),
        };
        bus.clone().publish(event.clone());
        assert_eq!(rx.recv().await.ok(), Some(event));
    }
}
