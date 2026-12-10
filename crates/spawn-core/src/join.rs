//! The join code a node setup file carries: where the control machine is,
//! which key to pin, and an enrolment token. With it a node installs and
//! enrols without anyone typing anything.
//!
//! The token can only create *pending* nodes, which an admin must approve,
//! and it expires. A node setup file is still a credential: share it only
//! with machines you intend to manage.

use std::fmt;

use crate::{conf::Conf, identity::Fingerprint};

/// Name of the bundle entry that holds the join code.
pub const BUNDLE_ENTRY: &str = "join";
const VERSION: &str = "1";

/// A malformed join code.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the setup file's join code is damaged or from an incompatible version")]
pub struct JoinError;

/// Where and how a node joins its control machine.
#[derive(Clone, PartialEq, Eq)]
pub struct JoinCode {
    /// Control machine addresses (`host:port`), tried in order.
    pub addresses: Vec<String>,
    /// The control machine's key fingerprint, to pin.
    pub fingerprint: Fingerprint,
    /// Enrolment token (`se_…`).
    pub token: String,
}

impl fmt::Debug for JoinCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JoinCode")
            .field("addresses", &self.addresses)
            .field("fingerprint", &self.fingerprint)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl JoinCode {
    /// The text stored in a setup file.
    #[must_use]
    pub fn encode(&self) -> String {
        Conf::render(
            "Spawn join code",
            &[
                ("spawn_join", VERSION),
                ("addresses", &self.addresses.join(", ")),
                ("fingerprint", &self.fingerprint.to_string()),
                ("token", &self.token),
            ],
        )
    }

    /// Parses [`JoinCode::encode`] output.
    ///
    /// # Errors
    /// [`JoinError`] for anything malformed.
    pub fn decode(text: &str) -> Result<Self, JoinError> {
        let conf = Conf::parse(text, "join code").map_err(|_| JoinError)?;
        if conf.get("spawn_join") != Some(VERSION) {
            return Err(JoinError);
        }
        let addresses = conf.list("addresses");
        let fingerprint = conf
            .get("fingerprint")
            .and_then(|fp| fp.parse().ok())
            .ok_or(JoinError)?;
        let token = conf.get("token").ok_or(JoinError)?.to_owned();
        if addresses.is_empty() {
            return Err(JoinError);
        }
        Ok(Self {
            addresses,
            fingerprint,
            token,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_redacts() {
        let code = JoinCode {
            addresses: vec!["192.168.1.10:4433".into(), "ALEX-PC:4433".into()],
            fingerprint: Fingerprint::of(&spawn_proto::PublicKeyBytes::from([7; 32])),
            token: format!("se_{}", "ab".repeat(32)),
        };
        assert_eq!(JoinCode::decode(&code.encode()), Ok(code.clone()));
        assert!(!format!("{code:?}").contains(&code.token));
        assert_eq!(JoinCode::decode("spawn_join = 2\n"), Err(JoinError));
        assert_eq!(JoinCode::decode("garbage"), Err(JoinError));
    }
}
