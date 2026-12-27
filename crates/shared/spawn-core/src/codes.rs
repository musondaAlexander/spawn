//! Finding a computer by its connect code from anywhere (feature
//! `transport`). HUMAN-EYES PATH (AGENT.md §3.3).
//!
//! A code cannot be turned back into a key, so a node that can be asked by
//! code publishes one small signed record under a key **derived from the
//! code** on a pkarr server, by default the one iroh already uses to look up
//! addresses. The record names the node's real key; whoever knows the code
//! can derive the same key and read it.
//!
//! What this does and does not promise:
//! - The code is not a secret, so anyone may read, or overwrite, the record.
//!   A record is only believed if [`connect_code`] of the key it names is the
//!   code that was asked for, and the connection then proves that key. An
//!   overwritten record can make a computer unfindable, not reveal anything.
//! - A code is 30 bits: with hours of computing someone could make a key that
//!   has a given code and answer in that computer's place. The person at the
//!   real computer then sees no question, and gives nobody access.
//! - Finding a computer gives no access. Its user has to accept.
//!
//! A server (server edition) is found by its **number** the same way. Whoever
//! joins it gives it access, so nobody can be asked first and the number has
//! to be long enough to prove the key: see [`server_number`].

use std::{fmt, str::FromStr, time::Duration};

use iroh::{
    Endpoint, EndpointAddr, SecretKey, TransportAddr, Watcher,
    address_lookup::{
        AddrFilter, EndpointData, EndpointInfo, N0_DNS_PKARR_RELAY_PROD, PkarrError,
        PkarrPublisher, PkarrRelayClient, UserData,
    },
};
use sha2::{Digest as _, Sha256};
use spawn_proto::PublicKeyBytes;

use crate::{
    identity::{connect_code, server_number},
    net::{NetError, Relays, parse_key},
};

/// What a code is hashed with to make the record's key.
const RECORD_DOMAIN: &[u8] = b"spawn code record v1";
/// Marks the record's content.
const RECORD_PREFIX: &str = "spawn1:";
/// How often a node renews its record. Rarely, to save data on metered
/// connections; the server keeps records for days.
const RENEW: Duration = Duration::from_secs(60 * 60);
/// How long others may cache a record, in seconds.
const TTL: u32 = 60;
/// Time allowed for one lookup.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(12);
/// Lookups to try before giving up. The public directory sometimes answers
/// slowly or not at all, more often for a record published a moment ago;
/// the next try usually works.
const LOOKUP_TRIES: u32 = 3;

/// Where code records are kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum CodeDirectory {
    /// The public server iroh uses for address lookup.
    #[default]
    Public,
    /// An organisation's own pkarr server (`https://…/pkarr`). Records there
    /// also carry the node's addresses, so it works without public relays.
    Custom(String),
    /// Computers are only found by the control machine that set them up.
    Off,
}

impl CodeDirectory {
    /// The default for a relay setting: a network that keeps away from the
    /// public relays does not publish codes either.
    #[must_use]
    pub fn for_relays(relays: &Relays) -> Self {
        match relays {
            Relays::Public => Self::Public,
            Relays::Custom(_) | Relays::Disabled => Self::Off,
        }
    }

    fn url(&self) -> Option<&str> {
        match self {
            Self::Public => Some(N0_DNS_PKARR_RELAY_PROD),
            Self::Custom(url) => Some(url),
            Self::Off => None,
        }
    }
}

impl FromStr for CodeDirectory {
    type Err = NetError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.trim() {
            "" | "default" | "public" => Ok(Self::Public),
            "off" | "disabled" | "none" => Ok(Self::Off),
            url if url.starts_with("http://") || url.starts_with("https://") => {
                Ok(Self::Custom(url.trim_end_matches('/').to_owned()))
            }
            _ => Err(NetError::Directory),
        }
    }
}

impl fmt::Display for CodeDirectory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Public => "default",
            Self::Custom(url) => url,
            Self::Off => "off",
        })
    }
}

/// The digits a person typed, if there are `count`: spaces and dashes are
/// fine.
fn typed_digits(text: &str, count: usize) -> Option<String> {
    let digits: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    (digits.len() == count && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

/// The nine digits of a code typed by a person.
#[must_use]
pub fn code_digits(text: &str) -> Option<String> {
    typed_digits(text, 9)
}

/// The twenty digits of a server's number typed by a person.
#[must_use]
pub fn server_digits(text: &str) -> Option<String> {
    typed_digits(text, 20)
}

/// Whose digits a record is kept under. The two never mix: their lengths
/// differ, and so do the hashes they come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Digits {
    /// A computer's connect code.
    Code,
    /// A server's number.
    Server,
}

impl Digits {
    fn of(self, key: &PublicKeyBytes) -> String {
        match self {
            Self::Code => connect_code(key),
            Self::Server => server_number(key),
        }
        .replace(' ', "")
    }
}

/// The key a code's record is kept under.
fn record_key(digits: &str) -> SecretKey {
    let seed = Sha256::new()
        .chain_update(RECORD_DOMAIN)
        .chain_update(digits.as_bytes())
        .finalize();
    SecretKey::from_bytes(&seed.into())
}

/// Keeps a node's code record published until it is dropped.
#[derive(Debug)]
pub struct CodeBeacon {
    _publisher: PkarrPublisher,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for CodeBeacon {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl CodeBeacon {
    /// Publishes the record of `key`, which must be the endpoint's own.
    /// Returns `None` if the directory is off. Publishing happens in the
    /// background and is retried.
    ///
    /// # Errors
    /// [`NetError`] for a bad directory address.
    pub fn start(
        endpoint: &Endpoint,
        key: &PublicKeyBytes,
        directory: &CodeDirectory,
    ) -> Result<Option<Self>, NetError> {
        Self::publish(endpoint, key, directory, Digits::Code)
    }

    /// The same for a server's number.
    ///
    /// # Errors
    /// As [`CodeBeacon::start`].
    pub fn start_server(
        endpoint: &Endpoint,
        key: &PublicKeyBytes,
        directory: &CodeDirectory,
    ) -> Result<Option<Self>, NetError> {
        Self::publish(endpoint, key, directory, Digits::Server)
    }

    fn publish(
        endpoint: &Endpoint,
        key: &PublicKeyBytes,
        directory: &CodeDirectory,
        kind: Digits,
    ) -> Result<Option<Self>, NetError> {
        let Some(url) = directory.url() else {
            return Ok(None);
        };
        let digits = kind.of(key);
        let content: UserData = format!("{RECORD_PREFIX}{}", key.to_hex())
            .parse()
            .map_err(|_| NetError::Key)?;
        let publisher = PkarrPublisher::builder(url.parse().map_err(|_| NetError::Directory)?)
            .ttl(TTL)
            .republish_interval(RENEW)
            .addr_filter(AddrFilter::unfiltered())
            .build(record_key(&digits), endpoint.tls_config().clone());
        let data = move |addrs: Vec<TransportAddr>| {
            EndpointData::new(addrs).with_user_data(content.clone())
        };
        let mut addresses = endpoint.watch_addr();
        let public = matches!(directory, CodeDirectory::Public);
        let task = tokio::spawn({
            let publisher = publisher.clone();
            let endpoint = endpoint.clone();
            async move {
                if public {
                    // Findable only once it can be reached. The key is
                    // enough: iroh looks its addresses up as usual.
                    endpoint.online().await;
                    publisher.update_endpoint_data(&data(Vec::new()));
                    return;
                }
                loop {
                    let addrs = addresses.get().addrs.into_iter().collect();
                    publisher.update_endpoint_data(&data(addrs));
                    if addresses.updated().await.is_err() {
                        return;
                    }
                }
            }
        });
        Ok(Some(Self {
            _publisher: publisher,
            task,
        }))
    }
}

/// Why no computer was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FindError {
    /// Not nine digits.
    #[error("a connect code has 9 digits")]
    NotACode,
    /// No (believable) record for this code.
    #[error("no computer has that code")]
    Unknown,
    /// The directory did not answer.
    #[error("the code directory cannot be reached")]
    Unreachable,
    /// Looking up codes is turned off here.
    #[error("connecting by code to other networks is turned off")]
    Off,
}

/// A computer found by its code.
#[derive(Debug, Clone)]
pub struct Found {
    /// Its key; the connection proves it.
    pub key: PublicKeyBytes,
    /// What to dial.
    pub addr: EndpointAddr,
}

/// Looks up the computer whose connect code is `code`.
///
/// # Errors
/// [`FindError`].
pub async fn find(
    endpoint: &Endpoint,
    directory: &CodeDirectory,
    code: &str,
) -> Result<Found, FindError> {
    let digits = code_digits(code).ok_or(FindError::NotACode)?;
    look_up(endpoint, directory, &digits, Digits::Code).await
}

/// Looks up the server whose number is `number`.
///
/// # Errors
/// [`FindError`].
pub async fn find_server(
    endpoint: &Endpoint,
    directory: &CodeDirectory,
    number: &str,
) -> Result<Found, FindError> {
    let digits = server_digits(number).ok_or(FindError::NotACode)?;
    look_up(endpoint, directory, &digits, Digits::Server).await
}

async fn look_up(
    endpoint: &Endpoint,
    directory: &CodeDirectory,
    digits: &str,
    kind: Digits,
) -> Result<Found, FindError> {
    let url = directory
        .url()
        .ok_or(FindError::Off)?
        .parse()
        .map_err(|_| FindError::Off)?;
    let resolver = endpoint
        .dns_resolver()
        .map_err(|_| FindError::Unreachable)?
        .clone();
    let client = PkarrRelayClient::new(url, endpoint.tls_config().clone(), resolver);
    let record = record_key(digits).public();
    let mut packet = None;
    for attempt in 1..=LOOKUP_TRIES {
        match tokio::time::timeout(LOOKUP_TIMEOUT, client.resolve(record)).await {
            Ok(Ok(found)) => {
                packet = Some(found);
                break;
            }
            Ok(Err(err)) if no_record(&err) => return Err(FindError::Unknown),
            Ok(Err(err)) => {
                tracing::warn!(attempt, err = %format!("{err:#}"), "cannot look up a connect code");
            }
            Err(_) => tracing::warn!(attempt, "the code directory did not answer in time"),
        }
        if attempt < LOOKUP_TRIES {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
    let packet = packet.ok_or(FindError::Unreachable)?;
    let info = EndpointInfo::from_pkarr_signed_packet(&packet).map_err(|_| FindError::Unknown)?;
    believe(digits, kind, &info).ok_or_else(|| {
        tracing::warn!("ignoring a code record that does not match its code");
        FindError::Unknown
    })
}

/// The directory answered that it has nothing under this code.
fn no_record(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut cause = Some(err);
    while let Some(err) = cause {
        if let Some(PkarrError::HttpRequest { status, .. }) = err.downcast_ref::<PkarrError>() {
            return status.as_u16() == 404;
        }
        cause = err.source();
    }
    false
}

/// The computer a record names, if its key really has this code.
fn believe(digits: &str, kind: Digits, info: &EndpointInfo) -> Option<Found> {
    let key = info.user_data()?.as_ref().strip_prefix(RECORD_PREFIX)?;
    let key = parse_key(key).ok()?;
    if kind.of(&key) != digits {
        return None;
    }
    let id = iroh::PublicKey::from_bytes(&key.0).ok()?;
    let addr = info
        .addrs()
        .fold(EndpointAddr::new(id), |addr, one| match one {
            TransportAddr::Relay(url) => addr.with_relay_url(url.clone()),
            TransportAddr::Ip(ip) => addr.with_ip_addr(*ip),
            _ => addr,
        });
    Some(Found { key, addr })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        identity::NodeIdentity,
        net::{Accepts, NetConfig, endpoint},
    };

    #[test]
    fn codes_are_read_as_people_type_them() {
        for text in ["813542116", "813 542 116", " 813-542-116 "] {
            assert_eq!(code_digits(text).as_deref(), Some("813542116"));
        }
        for text in ["", "813 542 11", "813 542 1167", "81354211x", "٨١٣٥٤٢١١٦"] {
            assert_eq!(code_digits(text), None, "{text:?}");
        }
    }

    #[test]
    fn directory_settings_parse() {
        assert_eq!("default".parse(), Ok(CodeDirectory::Public));
        assert_eq!("off".parse(), Ok(CodeDirectory::Off));
        assert_eq!(
            "https://codes.example.com/pkarr/".parse(),
            Ok(CodeDirectory::Custom(
                "https://codes.example.com/pkarr".into()
            ))
        );
        assert!("codes".parse::<CodeDirectory>().is_err());
        // A network kept off the public relays stays off the public directory.
        assert_eq!(
            CodeDirectory::for_relays(&Relays::Disabled),
            CodeDirectory::Off
        );
        assert_eq!(
            CodeDirectory::for_relays(&Relays::Public),
            CodeDirectory::Public
        );
    }

    #[test]
    fn only_a_record_whose_key_has_the_code_is_believed() {
        let node = NodeIdentity::generate().unwrap().public_key();
        let digits = connect_code(&node).replace(' ', "");
        let record = |content: &str| {
            EndpointInfo::from_parts(
                record_key(&digits).public(),
                EndpointData::new(Vec::new()).with_user_data(content.parse().unwrap()),
            )
        };
        let good = record(&format!("{RECORD_PREFIX}{}", node.to_hex()));
        assert_eq!(believe(&digits, Digits::Code, &good).unwrap().key, node);

        // Anyone can write under a code; naming another key gets nowhere.
        let other = NodeIdentity::generate().unwrap().public_key();
        let planted = record(&format!("{RECORD_PREFIX}{}", other.to_hex()));
        assert!(believe(&digits, Digits::Code, &planted).is_none());
        for junk in ["", "spawn1:", "spawn1:zz", "hello"] {
            assert!(
                believe(&digits, Digits::Code, &record(junk)).is_none(),
                "{junk:?}"
            );
        }
    }

    /// The real public directory: publish under a random key's code and find
    /// it again from another endpoint.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs internet access: uses the public code directory"]
    async fn a_code_is_found_through_the_public_directory() {
        let node = NodeIdentity::generate().unwrap();
        let config = NetConfig {
            accept: Accepts::Asks,
            ..NetConfig::default()
        };
        let there = endpoint(&node, &config).await.unwrap();
        let _beacon = CodeBeacon::start(&there, &node.public_key(), &CodeDirectory::Public)
            .unwrap()
            .unwrap();
        let here = endpoint(&NodeIdentity::generate().unwrap(), &NetConfig::default())
            .await
            .unwrap();
        let code = connect_code(&node.public_key());
        let started = std::time::Instant::now();
        let found = loop {
            match find(&here, &CodeDirectory::Public, &code).await {
                Ok(found) => break found,
                Err(err) => {
                    assert!(started.elapsed() < Duration::from_secs(60), "{err}");
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
        };
        eprintln!("found after {:?}", started.elapsed());
        assert_eq!(found.key, node.public_key());
        let connection = tokio::time::timeout(Duration::from_secs(30), async {
            let accept = async { there.accept().await.unwrap().await.unwrap() };
            let dial = async {
                loop {
                    // Its address may be published a moment after its code.
                    match here.connect(found.addr.clone(), crate::net::ASK_ALPN).await {
                        Ok(connection) => break connection,
                        Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
                    }
                }
            };
            tokio::join!(accept, dial).1
        })
        .await
        .unwrap();
        assert_eq!(crate::net::peer_key(&connection), node.public_key());
        eprintln!("connected after {:?}", started.elapsed());

        let nobody = NodeIdentity::generate().unwrap().public_key();
        assert_eq!(
            find(&here, &CodeDirectory::Public, &connect_code(&nobody))
                .await
                .unwrap_err(),
            FindError::Unknown
        );
    }
}
