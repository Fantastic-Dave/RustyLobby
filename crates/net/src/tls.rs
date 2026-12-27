//! TLS over a stream from [`crate::connect`]. A server's certificate has to be good, or be exactly
//! the one whose fingerprint the person typed in.

use crate::{err, Stream};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use sha2::{Digest, Sha256};
use std::{io, sync::{Arc, OnceLock}};
use tokio_rustls::{rustls::{self, client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier}, crypto::CryptoProvider, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme}, TlsConnector};

// The same one the HTTP library uses. A second would only add size.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    static P: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    P.get_or_init(|| Arc::new(rustls::crypto::ring::default_provider())).clone()
}

pub fn config() -> Arc<ClientConfig> {
    static C: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    C.get_or_init(|| {
        let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        Arc::new(ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().expect("TLS setup").with_root_certificates(roots).with_no_client_auth())
    }).clone()
}

/// `pin`: the SHA-256 fingerprint of the one certificate to accept.
pub async fn wrap(s: Stream, host: &str, pin: Option<&str>) -> io::Result<Stream> {
    let name = ServerName::try_from(host.trim_matches(['[', ']']).to_string()).map_err(|_| err("that isn't a server name"))?;
    let Some(pin) = pin.map(clean).filter(|p| !p.is_empty()) else {
        // Checked the normal way.
        return match TlsConnector::from(config()).connect(name.clone(), s).await {
            Ok(s) => Ok(Box::new(s)),
            Err(e) => {
                let why = match e.get_ref().and_then(|x| x.downcast_ref::<rustls::Error>()) {
                    Some(rustls::Error::InvalidCertificate(c)) => match c {
                        rustls::CertificateError::Expired | rustls::CertificateError::ExpiredContext { .. } => "its certificate has expired".to_string(),
                        rustls::CertificateError::NotValidForName | rustls::CertificateError::NotValidForNameContext { .. } => "its certificate is for another server".into(),
                        rustls::CertificateError::UnknownIssuer => "its certificate isn't from an authority anyone vouches for".into(),
                        _ => format!("its certificate wasn't accepted ({c:?})"),
                    },
                    _ => e.to_string(),
                };
                Err(err(why))
            }
        };
    };
    if pin.len() != 64 { return Err(err("a SHA-256 fingerprint has 64 letters and digits")) }
    let c = ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().expect("TLS setup").dangerous().with_custom_certificate_verifier(Arc::new(Pinned(pin))).with_no_client_auth();
    let s = TlsConnector::from(Arc::new(c)).connect(name, s).await.map_err(|e| err(match e.get_ref().and_then(|x| x.downcast_ref::<rustls::Error>()) { Some(rustls::Error::General(m)) => m.clone(), _ => e.to_string() }))?;
    Ok(Box::new(s))
}

fn clean(s: &str) -> String { s.chars().filter(char::is_ascii_hexdigit).collect::<String>().to_ascii_lowercase() }

pub fn fingerprint(der: &[u8]) -> String { Sha256::digest(der).iter().map(|b| format!("{b:02x}")).collect() }

#[derive(Debug)]
struct Pinned(String);

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(&self, end: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        let f = fingerprint(end);
        if f == self.0 { Ok(ServerCertVerified::assertion()) } else { Err(rustls::Error::General(format!("its certificate changed. The fingerprint is now {f}"))) }
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> { rustls::crypto::verify_tls12_signature(m, c, d, &provider().signature_verification_algorithms) }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> { rustls::crypto::verify_tls13_signature(m, c, d, &provider().signature_verification_algorithms) }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { provider().signature_verification_algorithms.supported_schemes() }
}
