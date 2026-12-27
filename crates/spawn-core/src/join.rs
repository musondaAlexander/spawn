//! The join code a node setup file carries: which control machine to join
//! (its public key, which is also what the node dials and pins), how to
//! reach it (relay and direct address hints), and an enrolment token. With
//! it a node installs and enrols without anyone typing anything, on any
//! network.
//!
//! The token can only create *pending* nodes, which an admin must approve,
//! and it expires. A node setup file is still a credential: share it only
//! with machines you intend to manage.

use std::fmt;

use spawn_proto::PublicKeyBytes;

use crate::{conf::Conf, identity::Fingerprint};

/// Name of the bundle entry that holds the join code.
pub const BUNDLE_ENTRY: &str = "join";
/// The agent program in a Windows node setup file, which is the Spawn
/// window's program with the agent and the join code appended.
pub const AGENT_ENTRY: &str = "agent";
/// The Spawn window's program, in the agent's own setup file.
pub const WINDOW_ENTRY: &str = "window";
/// Marks the public client setup file, which joins nobody: the computer
/// gets a code, and people who ask by it have to be accepted there. Its
/// content is not read.
pub const CLIENT_ENTRY: &str = "client";
/// Version 2: the control machine's key instead of only its fingerprint
/// (the iroh transport dials by key).
const VERSION: &str = "2";

/// A malformed join code.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the setup file's join code is damaged or from an incompatible version")]
pub struct JoinError;

/// Where and how a node joins its control machine.
#[derive(Clone, PartialEq, Eq)]
pub struct JoinCode {
    /// The control machine's public key.
    pub key: PublicKeyBytes,
    /// Relay setting for the node: `None` for the public default,
    /// `disabled`, or a relay URL.
    pub relay: Option<String>,
    /// Direct address hints (`host:port`); may be empty.
    pub addresses: Vec<String>,
    /// Enrolment token (`se_…`).
    pub token: String,
}

impl fmt::Debug for JoinCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JoinCode")
            .field("key", &self.key)
            .field("relay", &self.relay)
            .field("addresses", &self.addresses)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Parses a public key written as 64 hex characters.
#[must_use]
pub fn parse_key(text: &str) -> Option<PublicKeyBytes> {
    let text = text.trim();
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut key = [0_u8; 32];
    for (index, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(PublicKeyBytes::from(key))
}

impl JoinCode {
    /// The control machine's fingerprint, for people to compare.
    #[must_use]
    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::of(&self.key)
    }

    /// The text stored in a setup file.
    #[must_use]
    pub fn encode(&self) -> String {
        Conf::render(
            "Spawn join code",
            &[
                ("spawn_join", VERSION),
                ("key", &self.key.to_hex()),
                ("relay", self.relay.as_deref().unwrap_or_default()),
                ("addresses", &self.addresses.join(", ")),
                ("token", &self.token),
            ],
        )
    }

    /// Parses [`JoinCode::encode`] output.
    ///
    /// # Errors
    /// [`JoinError`] for anything malformed or from another version.
    pub fn decode(text: &str) -> Result<Self, JoinError> {
        let conf = Conf::parse(text, "join code").map_err(|_| JoinError)?;
        if conf.get("spawn_join") != Some(VERSION) {
            return Err(JoinError);
        }
        Ok(Self {
            key: conf.get("key").and_then(parse_key).ok_or(JoinError)?,
            relay: conf.get("relay").map(str::to_owned),
            addresses: conf.list("addresses"),
            token: conf.get("token").ok_or(JoinError)?.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code() -> JoinCode {
        JoinCode {
            key: PublicKeyBytes::from([7; 32]),
            relay: None,
            addresses: vec!["192.168.1.10:4433".into(), "ALEX-PC:4433".into()],
            token: format!("se_{}", "ab".repeat(32)),
        }
    }

    #[test]
    fn round_trips_and_redacts() {
        let code = code();
        assert_eq!(JoinCode::decode(&code.encode()), Ok(code.clone()));
        assert!(!format!("{code:?}").contains(&code.token));
        let mut custom = code.clone();
        custom.relay = Some("https://relay.example.com/".into());
        custom.addresses.clear();
        assert_eq!(JoinCode::decode(&custom.encode()), Ok(custom));
        assert_eq!(code.fingerprint(), Fingerprint::of(&code.key));
    }

    #[test]
    fn other_versions_and_damage_are_refused() {
        let old = "spawn_join = 1\naddresses = a:1\nfingerprint = SHA256:00\ntoken = se_x\n";
        assert_eq!(JoinCode::decode(old), Err(JoinError));
        assert_eq!(JoinCode::decode("garbage"), Err(JoinError));
        let broken = code().encode().replace(&"07".repeat(32), "zz");
        assert_eq!(JoinCode::decode(&broken), Err(JoinError));
    }
}
