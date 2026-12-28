//! Where a model is reached.

use std::{fmt, net::IpAddr};

use reqwest::Url;

/// Why an address is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    /// It is no address.
    #[error("write an address such as http://127.0.0.1:8080 or https://api.example.com/v1")]
    Unreadable,
    /// Keys and conversations would cross a network unprotected.
    #[error("only this computer can be reached with http; use https")]
    Unprotected,
}

/// The base address of an OpenAI-style API, such as
/// `http://127.0.0.1:8080/v1`. HTTPS, unless it is on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address(Url);

impl Address {
    /// Reads an address. Without a path, `/v1` is meant.
    ///
    /// # Errors
    /// [`AddressError`].
    pub fn parse(text: &str) -> Result<Self, AddressError> {
        let mut url = Url::parse(text.trim()).map_err(|_| AddressError::Unreadable)?;
        let plain = url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none();
        if !plain || url.host_str().is_none() {
            return Err(AddressError::Unreadable);
        }
        let path = url.path().trim_end_matches('/').to_owned();
        url.set_path(if path.is_empty() { "/v1" } else { &path });
        let address = Self(url);
        match address.0.scheme() {
            "https" => Ok(address),
            "http" if address.is_here() => Ok(address),
            "http" => Err(AddressError::Unprotected),
            _ => Err(AddressError::Unreadable),
        }
    }

    /// Whether it is on this computer: what is said does not leave it.
    #[must_use]
    pub fn is_here(&self) -> bool {
        let host = self.host();
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }

    /// Whether a connection to it is encrypted.
    pub(crate) fn is_encrypted(&self) -> bool {
        self.0.scheme() == "https"
    }

    /// The computer it names, to show where a conversation goes.
    #[must_use]
    pub fn host(&self) -> &str {
        self.0.host_str().unwrap_or_default()
    }

    /// Where it lists its models.
    pub(crate) fn models(&self) -> String {
        // Anthropic gives 20 at a time unless asked for more; others may
        // refuse a field they do not know.
        let all = if self.host() == "api.anthropic.com" {
            "?limit=1000"
        } else {
            ""
        };
        format!("{self}/models{all}")
    }

    pub(crate) fn completions(&self) -> String {
        format!("{self}/chat/completions")
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_str().trim_end_matches('/'))
    }
}
