//! Bearer secrets: API tokens (`st_…`) and enrolment tokens (`se_…`).
//! HUMAN-EYES PATH. 32 random bytes as 64 lowercase hex digits after the
//! prefix. Only `SHA-256(token)` is ever stored (guard G3); the tokens are
//! high-entropy, so a fast hash is the right tool here.

use std::fmt::{self, Write as _};

use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

/// Prefix of API tokens.
pub(crate) const API_PREFIX: &str = "st_";
/// Prefix of enrolment tokens.
pub(crate) const ENROLL_PREFIX: &str = "se_";
const HEX_LEN: usize = 64;

/// A secret token. `Debug` is redacted and there is no `Display`, so a token
/// cannot reach a log by accident. The memory is wiped on drop.
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Wraps a token received from outside (a request, an agent).
    #[must_use]
    pub fn new(token: String) -> Self {
        Self(Zeroizing::new(token))
    }

    /// The token, for the one place that must hand it over.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// A fresh token with `prefix`.
    pub(crate) fn generate(prefix: &str) -> Self {
        let mut bytes = Zeroizing::new([0_u8; 32]);
        getrandom::fill(bytes.as_mut()).expect("OS random source unavailable");
        let mut token = Zeroizing::new(String::with_capacity(prefix.len() + HEX_LEN));
        token.push_str(prefix);
        for byte in bytes.iter() {
            let _ = write!(token, "{byte:02x}");
        }
        Self(token)
    }

    /// `true` if the token has `prefix` followed by exactly 64 lowercase hex
    /// digits. Checked before any database lookup.
    pub(crate) fn has_shape(&self, prefix: &str) -> bool {
        self.0.strip_prefix(prefix).is_some_and(|hex| {
            hex.len() == HEX_LEN
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    }

    /// `SHA-256(token)`: the only form that is stored.
    pub(crate) fn hash(&self) -> [u8; 32] {
        Sha256::digest(self.0.as_bytes()).into()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_tokens_have_the_documented_shape() {
        let token = Secret::generate(API_PREFIX);
        assert!(token.has_shape(API_PREFIX));
        assert!(!token.has_shape(ENROLL_PREFIX));
        assert_eq!(token.expose().len(), 67);
        assert_ne!(token.expose(), Secret::generate(API_PREFIX).expose());
    }

    #[test]
    fn shape_check_rejects_near_misses() {
        let good = Secret::generate(ENROLL_PREFIX).expose().to_owned();
        for bad in [
            good.to_uppercase(),
            format!("{good}0"),
            good[..good.len() - 1].to_owned(),
            good.replacen("se_", "st_", 1),
            format!("{}g", &good[..good.len() - 1]),
        ] {
            assert!(!Secret::new(bad).has_shape(ENROLL_PREFIX));
        }
    }

    #[test]
    fn debug_is_redacted() {
        let token = Secret::generate(API_PREFIX);
        assert_eq!(format!("{token:?}"), "Secret(<redacted>)");
    }
}
