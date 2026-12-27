//! In-memory table of connected nodes, keyed by public key. The
//! orchestrator copies `last_seen` into the registry periodically.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::SystemTime,
};

use spawn_core::{
    identity::Fingerprint,
    net::{Connection, VarInt},
};
use spawn_proto::{Arch, HealthSummary, NodeId, Os, PublicKeyBytes, close};

/// What the relay knows about a connected node.
#[derive(Debug, Clone)]
pub struct SessionInfo {
    /// Authenticated node public key.
    pub public_key: PublicKeyBytes,
    /// Its fingerprint.
    pub fingerprint: Fingerprint,
    /// The registry's node id.
    pub node_id: NodeId,
    /// Agent version.
    pub agent_ver: String,
    /// Operating system.
    pub os: Os,
    /// CPU architecture.
    pub arch: Arch,
    /// Negotiated protocol version.
    pub proto_ver: u16,
    /// Remote address.
    /// `ip:port` of a direct connection, or `relay <url>`.
    pub remote: String,
    /// When the session started.
    pub connected_at: SystemTime,
    /// Last heartbeat (or connect time).
    pub last_seen: SystemTime,
    /// Last reported health summary.
    pub health: Option<HealthSummary>,
}

struct Entry {
    info: SessionInfo,
    connection: Connection,
    generation: u64,
}

/// Connected-node table.
#[derive(Default)]
pub struct Sessions {
    inner: Mutex<State>,
}

#[derive(Default)]
struct State {
    by_key: HashMap<PublicKeyBytes, Entry>,
    next_generation: u64,
}

impl Sessions {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while holding the lock cannot leave the map inconsistent.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers a session; an older connection from the same key is closed
    /// with [`close::SUPERSEDED`]. Returns the session's generation.
    pub(crate) fn insert(&self, info: SessionInfo, connection: Connection) -> u64 {
        let mut state = self.lock();
        state.next_generation += 1;
        let generation = state.next_generation;
        let key = info.public_key;
        if let Some(old) = state.by_key.insert(
            key,
            Entry {
                info,
                connection,
                generation,
            },
        ) {
            old.connection
                .close(VarInt::from_u32(close::SUPERSEDED), b"superseded");
        }
        gauge(state.by_key.len());
        generation
    }

    /// Records a heartbeat.
    pub(crate) fn heartbeat(&self, key: &PublicKeyBytes, health: HealthSummary) {
        if let Some(entry) = self.lock().by_key.get_mut(key) {
            entry.info.last_seen = SystemTime::now();
            entry.info.health = Some(health);
        }
    }

    /// Removes the session if it is still the given generation.
    pub(crate) fn remove(&self, key: &PublicKeyBytes, generation: u64) {
        let mut state = self.lock();
        if state
            .by_key
            .get(key)
            .is_some_and(|entry| entry.generation == generation)
        {
            state.by_key.remove(key);
        }
        gauge(state.by_key.len());
    }

    /// Closes the connection of a node that was just revoked, with
    /// [`close::REVOKED`] so its agent stops. Returns whether it was connected.
    pub fn revoke(&self, node_id: &NodeId) -> bool {
        let state = self.lock();
        let mut found = false;
        for entry in state
            .by_key
            .values()
            .filter(|entry| &entry.info.node_id == node_id)
        {
            entry
                .connection
                .close(VarInt::from_u32(close::REVOKED), b"revoked");
            found = true;
        }
        found
    }

    /// Closes every connection with `code` (e.g. on shutdown).
    pub fn close_all(&self, code: u32, reason: &[u8]) {
        for entry in self.lock().by_key.values() {
            entry.connection.close(VarInt::from_u32(code), reason);
        }
    }

    /// Closes every connection so each node is admitted again. Used when
    /// revocation events may have been missed.
    pub fn readmit_all(&self) {
        for entry in self.lock().by_key.values() {
            entry
                .connection
                .close(VarInt::from_u32(close::NORMAL), b"re-admission");
        }
    }

    /// The live connection of a node, by registry id.
    pub(crate) fn connection_of(&self, node_id: &NodeId) -> Option<Connection> {
        self.lock()
            .by_key
            .values()
            .find(|entry| &entry.info.node_id == node_id)
            .map(|entry| entry.connection.clone())
    }

    /// Snapshot of one node, by registry id.
    #[must_use]
    pub fn get_by_node(&self, node_id: &NodeId) -> Option<SessionInfo> {
        self.lock()
            .by_key
            .values()
            .find(|entry| &entry.info.node_id == node_id)
            .map(|entry| entry.info.clone())
    }

    /// Snapshot of all connected nodes.
    #[must_use]
    pub fn snapshot(&self) -> Vec<SessionInfo> {
        self.lock()
            .by_key
            .values()
            .map(|entry| entry.info.clone())
            .collect()
    }

    /// Snapshot of one node.
    #[must_use]
    pub fn get(&self, key: &PublicKeyBytes) -> Option<SessionInfo> {
        self.lock().by_key.get(key).map(|entry| entry.info.clone())
    }

    /// Number of connected nodes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().by_key.len()
    }

    /// `true` when no node is connected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "gauge value; node counts are far below 2^52"
)]
fn gauge(connected: usize) {
    metrics::gauge!("spawn_relay_connected_nodes").set(connected as f64);
}
