//! TLS with the same policy as RDP: trusted by the platform, or pinned by the user.

use std::sync::{Arc, Mutex};

use rustgate_core::trust::TrustStore;
use rustls::{
    AlertDescription, ClientConfig, DigitallySignedStruct, SignatureScheme, SupportedProtocolVersion,
    client::{Resumption, WebPkiServerVerifier, danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier}},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::{Identity, sha256_fingerprint};

/// What the certificate callback saw when it refused a certificate.
pub(crate) type Refused = Arc<Mutex<Option<Identity>>>;

/// Accepts a certificate the platform does not trust only if its fingerprint is pinned.
/// `key` turns the endpoint being verified into its trust store key.
pub(crate) fn pin_callback(trust: TrustStore, key: impl Fn(&str) -> String + Send + Sync + 'static) -> (ironrdp_tls::CertificateValidationCallback, Refused) {
    let refused = Refused::default();
    let out = refused.clone();
    let callback = Arc::new(move |der: &[u8], endpoint: &str, problem: &str| {
        let identity = Identity::check(&trust, key(endpoint), sha256_fingerprint(der), problem.into());
        let ok = identity.is_none();
        if !ok {
            *out.lock().expect("lock") = identity;
        }
        ok
    });
    (callback, refused)
}

/// Checks certificates for [`Tls`]: the platform decides, then the user's pins.
struct Pinned { platform: Arc<WebPkiServerVerifier>, key: String, trust: TrustStore, refused: Refused }

impl std::fmt::Debug for Pinned { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Pinned") } }

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(&self, cert: &CertificateDer<'_>, chain: &[CertificateDer<'_>], name: &ServerName<'_>, ocsp: &[u8], now: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        self.platform.verify_server_cert(cert, chain, name, ocsp, now).or_else(|e| match Identity::check(&self.trust, self.key.clone(), sha256_fingerprint(cert), why(&e)) {
            None => Ok(ServerCertVerified::assertion()),
            identity => { *self.refused.lock().expect("lock") = identity; Err(e) }
        })
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> { self.platform.verify_tls12_signature(m, c, d) }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> { self.platform.verify_tls13_signature(m, c, d) }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.platform.supported_verify_schemes() }
}

/// TLS to one server.
#[derive(Clone)]
pub(crate) struct Tls { config: Arc<ClientConfig>, checks: Arc<Pinned>, name: ServerName<'static> }

fn config(checks: Arc<Pinned>, versions: &[&'static SupportedProtocolVersion]) -> anyhow::Result<ClientConfig> {
    Ok(ClientConfig::builder_with_provider(provider()).with_protocol_versions(versions)?.dangerous().with_custom_certificate_verifier(checks).with_no_client_auth())
}

fn provider() -> Arc<CryptoProvider> { Arc::new(rustls::crypto::aws_lc_rs::default_provider()) }

/// Why a certificate needs the user's approval, in words they can use.
fn why(e: &rustls::Error) -> String {
    use rustls::{CertificateError as C, Error};
    match e {
        Error::InvalidCertificate(C::Expired | C::ExpiredContext { .. }) => "its certificate has expired",
        Error::InvalidCertificate(C::NotValidYet | C::NotValidYetContext { .. }) => "its certificate is not valid yet",
        Error::InvalidCertificate(C::NotValidForName | C::NotValidForNameContext { .. }) => "its certificate is for another name",
        Error::InvalidCertificate(C::Revoked) => "its certificate was withdrawn",
        // Self-signed ones, which most routers and small servers have.
        _ => "it made its certificate itself, or its issuer is unknown",
    }.into()
}

impl Tls {
    pub fn new(host: &str, key: String, trust: TrustStore) -> anyhow::Result<Self> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        if roots.is_empty() { anyhow::bail!("this computer has no list of trusted certificate authorities") }
        let platform = WebPkiServerVerifier::builder_with_provider(roots.into(), provider()).build()?;
        let checks = Arc::new(Pinned { platform, key, trust, refused: Refused::default() });
        let mut config = config(checks.clone(), rustls::DEFAULT_VERSIONS)?;
        config.resumption = Resumption::disabled();
        Ok(Self { config: Arc::new(config), checks, name: ServerName::try_from(host.to_owned())? })
    }

    /// A copy that remembers sessions, but none from before. Many FTP servers insist that a data
    /// connection continues the session of its own main connection. TLS 1.2 can do that any
    /// number of times; TLS 1.3 only as often as the server allows, so it comes second.
    pub fn fresh(&self, modern: bool) -> anyhow::Result<Self> {
        let mut config = config(self.checks.clone(), &[if modern { &rustls::version::TLS13 } else { &rustls::version::TLS12 }])?;
        config.resumption = Resumption::in_memory_sessions(8);
        Ok(Self { config: Arc::new(config), ..self.clone() })
    }

    /// Fails with an [`Identity`] if the user has to approve the server first.
    pub async fn connect<S: AsyncRead + AsyncWrite + Unpin>(&self, stream: S) -> anyhow::Result<tokio_rustls::client::TlsStream<S>> {
        match tokio_rustls::TlsConnector::from(self.config.clone()).connect(self.name.clone(), stream).await {
            Ok(s) => Ok(s),
            Err(e) => match self.checks.refused.lock().expect("lock").take() {
                Some(identity) => Err(identity.into()),
                None => Err(anyhow::Error::new(e).context("the encryption failed")),
            },
        }
    }
}

/// Whether the server gave up because it wants another version of TLS.
pub(crate) fn other_version(e: &anyhow::Error) -> bool {
    e.chain().filter_map(|e| e.downcast_ref::<std::io::Error>()?.get_ref()?.downcast_ref::<rustls::Error>())
        .any(|e| matches!(e, rustls::Error::AlertReceived(AlertDescription::ProtocolVersion | AlertDescription::HandshakeFailure) | rustls::Error::PeerIncompatible(_)))
}
