//! Fixed-size byte arrays with a compact serde encoding (a byte string).
//!
//! serde has no built-in impls for arrays longer than 32, and the default
//! array encoding is a tuple; this type encodes `[u8; N]` as length + bytes.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// `N` raw bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FixedBytes<const N: usize>(pub [u8; N]);

/// SHA-256 digest (hardware fingerprints, file hashes, policy digests).
pub type Digest = FixedBytes<32>;
/// ed25519 public key.
pub type PublicKeyBytes = FixedBytes<32>;
/// ed25519 signature.
pub type SignatureBytes = FixedBytes<64>;

impl<const N: usize> FixedBytes<N> {
    /// Lowercase hex encoding.
    #[must_use]
    pub fn to_hex(&self) -> String {
        use fmt::Write as _;
        self.0
            .iter()
            .fold(String::with_capacity(N * 2), |mut out, b| {
                let _ = write!(out, "{b:02x}");
                out
            })
    }
}

impl<const N: usize> From<[u8; N]> for FixedBytes<N> {
    fn from(bytes: [u8; N]) -> Self {
        Self(bytes)
    }
}

impl<const N: usize> AsRef<[u8]> for FixedBytes<N> {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl<const N: usize> fmt::Debug for FixedBytes<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FixedBytes<{N}>({})", self.to_hex())
    }
}

impl<const N: usize> Serialize for FixedBytes<N> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

impl<'de, const N: usize> Deserialize<'de> for FixedBytes<N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_bytes(FixedBytesVisitor::<N>)
    }
}

struct FixedBytesVisitor<const N: usize>;

impl<'de, const N: usize> de::Visitor<'de> for FixedBytesVisitor<N> {
    type Value = FixedBytes<N>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{N} bytes")
    }

    fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<Self::Value, E> {
        <[u8; N]>::try_from(value)
            .map(FixedBytes)
            .map_err(|_| E::invalid_length(value.len(), &self))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = [0_u8; N];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = seq
                .next_element()?
                .ok_or_else(|| de::Error::invalid_length(i, &self))?;
        }
        if seq.next_element::<u8>()?.is_some() {
            return Err(de::Error::invalid_length(N + 1, &self));
        }
        Ok(FixedBytes(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_postcard_as_length_prefixed_bytes() {
        let sig = SignatureBytes::from([7_u8; 64]);
        let bytes = postcard::to_stdvec(&sig).unwrap();
        assert_eq!(bytes.len(), 1 + 64, "varint length + payload");
        assert_eq!(postcard::from_bytes::<SignatureBytes>(&bytes).unwrap(), sig);
    }

    #[test]
    fn wrong_length_is_rejected() {
        let short = postcard::to_stdvec(&FixedBytes([1_u8; 31])).unwrap();
        assert!(postcard::from_bytes::<Digest>(&short).is_err());
    }

    #[test]
    fn hex_is_lowercase() {
        assert_eq!(FixedBytes([0xAB, 0x01]).to_hex(), "ab01");
    }
}
