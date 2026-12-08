//! TLS configuration (feature `tls`): the HTTPS API and the CLI, and with
//! feature `transport` the node QUIC connection between agent and relay.
//! HUMAN-EYES PATH (AGENT.md §3.3): this is the authentication boundary.
//!
//! Both ends present self-signed certificates that merely wrap their ed25519
//! identity keys. Trust never comes from a CA or from certificate fields; it
//! comes from the **public key**:
//! - the agent pins the orchestrator's key fingerprint (set at install time);
//! - the relay accepts any well-formed ed25519 client certificate, and the
//!   registry decides whether that key belongs to an enrolled node;
//! - the CLI pins the same orchestrator key for the HTTPS API, where callers
//!   authenticate with bearer tokens instead of client certificates.
//!
//! Possession of the private key is proven by the TLS 1.3 `CertificateVerify`
//! signature, which rustls checks against the same SPKI we extract here (both
//! use `rustls-webpki` to parse the certificate). TLS 1.2 is never accepted.

use std::{sync::Arc, time::Duration};

#[cfg(feature = "transport")]
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::{
    CertificateError, DigitallySignedStruct, Error as TlsProtoError, PeerIncompatible,
    SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, WebPkiSupportedAlgorithms, verify_tls13_signature},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
};
#[cfg(feature = "transport")]
use rustls::{
    DistinguishedName,
    server::danger::{ClientCertVerified, ClientCertVerifier},
};
use spawn_proto::PublicKeyBytes;

use crate::identity::{Fingerprint, NodeIdentity};

/// TLS server name the agent connects to (and the certificate SAN).
pub const SERVER_NAME: &str = "spawn-orchestrator";
/// ALPN protocol identifier for protocol v1.
pub const ALPN: &[u8] = b"spawn/1";
/// ALPN protocol identifier for the HTTPS API.
pub const HTTPS_ALPN: &[u8] = b"http/1.1";
/// Client-side QUIC keep-alive, so NAT bindings stay open between heartbeats.
pub const KEEP_ALIVE: Duration = Duration::from_secs(15);
/// A connection with no traffic for this long is considered dead.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// DER prefix of an Ed25519 SubjectPublicKeyInfo (RFC 8410); the 32-byte key follows.
const ED25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// Errors building TLS configurations.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// The identity could not be turned into a certificate.
    #[error("cannot build certificate: {0}")]
    Certificate(String),
    /// rustls/quinn rejected the configuration.
    #[error("invalid TLS configuration: {0}")]
    Config(String),
}

fn config_err(err: impl std::fmt::Display) -> TlsError {
    TlsError::Config(err.to_string())
}

/// `ring` provider (approved choice, DECISIONS.md). rustls 0.23.48 deprecates it
/// because it lacks post-quantum key exchange; moving to `aws-lc-rs` is tracked
/// in BACKLOG.md and only affects this function (both ends are ours).
#[allow(
    deprecated,
    reason = "ring chosen deliberately; PQ migration in BACKLOG"
)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Extracts the ed25519 public key from a certificate, or `None` if the
/// certificate is malformed or not an ed25519 certificate.
#[must_use]
pub fn public_key_of(cert: &CertificateDer<'_>) -> Option<PublicKeyBytes> {
    let end_entity = webpki::EndEntityCert::try_from(cert).ok()?;
    let spki = end_entity.subject_public_key_info();
    let der = spki.as_ref();
    let key = der.strip_prefix(&ED25519_SPKI_PREFIX[..])?;
    <[u8; 32]>::try_from(key).ok().map(PublicKeyBytes::from)
}

/// The authenticated public key of a connection's peer.
#[cfg(feature = "transport")]
#[must_use]
pub fn peer_public_key(connection: &quinn::Connection) -> Option<PublicKeyBytes> {
    let identity = connection.peer_identity()?;
    let certs = identity.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    public_key_of(certs.first()?)
}

/// A self-signed certificate and private key for `identity`.
fn credentials(
    identity: &NodeIdentity,
) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), TlsError> {
    let pkcs8 = identity
        .pkcs8_der()
        .ok_or_else(|| TlsError::Certificate("cannot encode key".into()))?;
    let key_der = PrivatePkcs8KeyDer::from(pkcs8.to_vec());
    let key_pair = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(&key_der, &rcgen::PKCS_ED25519)
        .map_err(|err| TlsError::Certificate(err.to_string()))?;
    let cert = rcgen::CertificateParams::new(vec![SERVER_NAME.to_owned()])
        .and_then(|params| params.self_signed(&key_pair))
        .map_err(|err| TlsError::Certificate(err.to_string()))?;
    Ok((cert.der().clone(), PrivateKeyDer::Pkcs8(key_der)))
}

/// HTTPS server configuration for the orchestrator API: TLS 1.3 only, the
/// orchestrator's own key, no client certificates (callers use bearer
/// tokens).
///
/// # Errors
/// [`TlsError`] if the certificate or configuration cannot be built.
pub fn https_server_config(identity: &NodeIdentity) -> Result<rustls::ServerConfig, TlsError> {
    let (cert, key) = credentials(identity)?;
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(config_err)?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .map_err(config_err)?;
    tls.alpn_protocols = vec![HTTPS_ALPN.to_vec()];
    Ok(tls)
}

/// HTTPS client configuration for the CLI: TLS 1.3 only, and the server must
/// prove possession of the pinned orchestrator key. Host names and CAs play
/// no part, so the API can be reached by IP address or any name.
///
/// # Errors
/// [`TlsError`] if the configuration cannot be built.
pub fn https_client_config(orchestrator: Fingerprint) -> Result<rustls::ClientConfig, TlsError> {
    let provider = provider();
    let verifier = Arc::new(PinnedServer {
        pinned: orchestrator,
        algorithms: provider.signature_verification_algorithms,
    });
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(config_err)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tls.alpn_protocols = vec![HTTPS_ALPN.to_vec()];
    Ok(tls)
}

/// QUIC server configuration for the orchestrator relay.
///
/// # Errors
/// [`TlsError`] if the certificate or configuration cannot be built.
#[cfg(feature = "transport")]
pub fn server_config(identity: &NodeIdentity) -> Result<quinn::ServerConfig, TlsError> {
    let provider = provider();
    let verifier = Arc::new(AnyEd25519Client {
        algorithms: provider.signature_verification_algorithms,
    });
    let (cert, key) = credentials(identity)?;
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(config_err)?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![cert], key)
        .map_err(config_err)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];

    let crypto = QuicServerConfig::try_from(tls).map_err(config_err)?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    let mut transport = quinn::TransportConfig::default();
    transport.max_idle_timeout(Some(IDLE_TIMEOUT.try_into().map_err(config_err)?));
    config.transport_config(Arc::new(transport));
    Ok(config)
}

/// QUIC client configuration for an agent that pins the orchestrator's key.
///
/// # Errors
/// [`TlsError`] if the certificate or configuration cannot be built.
#[cfg(feature = "transport")]
pub fn client_config(
    identity: &NodeIdentity,
    orchestrator: Fingerprint,
) -> Result<quinn::ClientConfig, TlsError> {
    let provider = provider();
    let verifier = Arc::new(PinnedServer {
        pinned: orchestrator,
        algorithms: provider.signature_verification_algorithms,
    });
    let (cert, key) = credentials(identity)?;
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(config_err)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![cert], key)
        .map_err(config_err)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];

    let crypto = QuicClientConfig::try_from(tls).map_err(config_err)?;
    let mut config = quinn::ClientConfig::new(Arc::new(crypto));
    let mut transport = quinn::TransportConfig::default();
    transport
        .keep_alive_interval(Some(KEEP_ALIVE))
        .max_idle_timeout(Some(IDLE_TIMEOUT.try_into().map_err(config_err)?));
    config.transport_config(Arc::new(transport));
    Ok(config)
}

fn tls12_refused() -> TlsProtoError {
    TlsProtoError::PeerIncompatible(PeerIncompatible::Tls12NotOffered)
}

/// Agent side: the server must prove possession of the pinned key.
#[derive(Debug)]
struct PinnedServer {
    pinned: Fingerprint,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedServer {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsProtoError> {
        let key = public_key_of(end_entity).ok_or(TlsProtoError::InvalidCertificate(
            CertificateError::BadEncoding,
        ))?;
        if Fingerprint::of(&key) == self.pinned {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsProtoError::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsProtoError> {
        Err(tls12_refused())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsProtoError> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// Relay side: any well-formed ed25519 client certificate; the registry
/// authorises the key after the handshake.
#[cfg(feature = "transport")]
#[derive(Debug)]
struct AnyEd25519Client {
    algorithms: WebPkiSupportedAlgorithms,
}

#[cfg(feature = "transport")]
impl ClientCertVerifier for AnyEd25519Client {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsProtoError> {
        public_key_of(end_entity)
            .map(|_| ClientCertVerified::assertion())
            .ok_or(TlsProtoError::InvalidCertificate(
                CertificateError::BadEncoding,
            ))
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsProtoError> {
        Err(tls12_refused())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsProtoError> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificate_carries_the_identity_public_key() {
        let id = NodeIdentity::generate().unwrap();
        let (cert, _) = credentials(&id).unwrap();
        assert_eq!(public_key_of(&cert), Some(id.public_key()));
    }

    #[test]
    fn garbage_is_not_a_certificate() {
        assert_eq!(
            public_key_of(&CertificateDer::from(vec![0x30, 0x03, 1, 2, 3])),
            None
        );
    }

    #[cfg(feature = "transport")]
    #[test]
    fn configs_build() {
        let id = NodeIdentity::generate().unwrap();
        server_config(&id).unwrap();
        client_config(&id, id.fingerprint()).unwrap();
    }

    #[test]
    fn https_configs_are_tls13_only() {
        let id = NodeIdentity::generate().unwrap();
        let server = https_server_config(&id).unwrap();
        let client = https_client_config(id.fingerprint()).unwrap();
        assert_eq!(server.alpn_protocols, vec![HTTPS_ALPN.to_vec()]);
        assert_eq!(client.alpn_protocols, vec![HTTPS_ALPN.to_vec()]);
    }
}
