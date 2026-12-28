//! TLS over a stream from [`crate::connect`]. A server's certificate has to be good, or be exactly
//! the one whose fingerprint the person typed in.

use crate::{err, Stream};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use rustls_pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use sha2::{Digest, Sha256};
use std::{io, sync::{Arc, Mutex, OnceLock}};
use tokio_rustls::{rustls::{self, client::{danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier}, WebPkiServerVerifier}, crypto::CryptoProvider, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme}, TlsConnector};

// The same one the HTTP library uses. A second would only add size.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    static P: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    P.get_or_init(|| Arc::new(rustls::crypto::ring::default_provider())).clone()
}

fn config() -> Arc<ClientConfig> {
    static C: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    C.get_or_init(|| {
        let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        Arc::new(ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().expect("TLS setup").with_root_certificates(roots).with_no_client_auth())
    }).clone()
}

/// A certificate of our own, for servers that know people by it.
#[derive(Clone)]
pub struct Identity { cert: Vec<u8>, key: Vec<u8> }

impl Identity {
    pub fn new() -> io::Result<Identity> {
        let bad = |e: rcgen::Error| err(format!("Couldn't make a certificate: {e}"));
        let key = rcgen::KeyPair::generate().map_err(bad)?;
        let mut p = rcgen::CertificateParams::default();
        p.distinguished_name = rcgen::DistinguishedName::new();
        // The same for everyone, so it says nothing about whose it is.
        p.distinguished_name.push(rcgen::DnType::CommonName, "Rusty Lobby");
        p.not_before = rcgen::date_time_ymd(2020, 1, 1);
        p.not_after = rcgen::date_time_ymd(2099, 1, 1);
        p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
        let cert = p.self_signed(&key).map_err(bad)?;
        Ok(Identity { cert: cert.der().to_vec(), key: key.serialize_der() })
    }
    /// For keeping it somewhere safe.
    pub fn write(&self) -> String { format!("{}.{}", B64.encode(&self.cert), B64.encode(&self.key)) }
    pub fn read(s: &str) -> Option<Identity> { let (c, k) = s.split_once('.')?; Some(Identity { cert: B64.decode(c).ok()?, key: B64.decode(k).ok()? }) }
}

/// Why there's no secure connection.
pub struct Refused {
    pub why: String,
    /// Set when the only trouble was the server's certificate, and then it's that one's.
    pub fingerprint: String,
}

/// `pin`: the SHA-256 fingerprint of the one certificate to accept.
pub async fn wrap(s: Stream, host: &str, pin: Option<&str>) -> io::Result<Stream> { inner(s, host, pin, None, true).await.map_err(|e| err(e.why)) }

/// The same, with our own certificate, and it says which one was refused.
pub async fn open(s: Stream, host: &str, pin: Option<&str>, me: Option<&Identity>) -> Result<Stream, Refused> { inner(s, host, pin, me, false).await }

async fn inner(s: Stream, host: &str, pin: Option<&str>, me: Option<&Identity>, plain: bool) -> Result<Stream, Refused> {
    let fail = |why: String| Refused { why, fingerprint: String::new() };
    let name = ServerName::try_from(host.trim_matches(['[', ']']).to_string()).map_err(|_| fail("that isn't a server name".into()))?;
    let pin = pin.map(clean).filter(|p| !p.is_empty());
    if pin.as_ref().is_some_and(|p| p.len() != 64) { return Err(fail("a SHA-256 fingerprint has 64 letters and digits".into())) }
    let seen = Arc::new(Mutex::new(String::new()));
    // The shared one remembers servers, which makes coming back to them quicker.
    let config = if plain && pin.is_none() { config() } else {
        static NORMAL: OnceLock<Arc<WebPkiServerVerifier>> = OnceLock::new();
        let normal = NORMAL.get_or_init(|| WebPkiServerVerifier::builder_with_provider(Arc::new(RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() }), provider()).build().expect("TLS setup")).clone();
        let b = ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().map_err(|e| fail(e.to_string()))?.dangerous().with_custom_certificate_verifier(Arc::new(Checked { pin, normal, seen: seen.clone() }));
        Arc::new(match me {
            Some(i) => b.with_client_auth_cert(vec![CertificateDer::from(i.cert.clone())], PrivatePkcs8KeyDer::from(i.key.clone()).into()).map_err(|e| fail(e.to_string()))?,
            None => b.with_no_client_auth(),
        })
    };
    TlsConnector::from(config).connect(name, s).await.map(|s| Box::new(s) as Stream).map_err(|e| {
        use rustls::CertificateError as C;
        let why = match e.get_ref().and_then(|x| x.downcast_ref::<rustls::Error>()) {
            Some(rustls::Error::InvalidCertificate(c)) => match c {
                C::Expired | C::ExpiredContext { .. } => "its certificate has expired".to_string(),
                C::NotValidForName | C::NotValidForNameContext { .. } => "its certificate is for another server".into(),
                // What a self-made certificate gives, depending on how it was made.
                C::UnknownIssuer | C::Other(_) => "its certificate isn't from an authority anyone vouches for".into(),
                _ => format!("its certificate wasn't accepted ({c:?})"),
            },
            Some(rustls::Error::General(m)) => m.clone(),
            _ => e.to_string(),
        };
        Refused { why, fingerprint: std::mem::take(&mut *seen.lock().unwrap()) }
    })
}

fn clean(s: &str) -> String { s.chars().filter(char::is_ascii_hexdigit).collect::<String>().to_ascii_lowercase() }

pub fn fingerprint(der: &[u8]) -> String { Sha256::digest(der).iter().map(|b| format!("{b:02x}")).collect() }

#[derive(Debug)]
struct Checked { pin: Option<String>, normal: Arc<WebPkiServerVerifier>, seen: Arc<Mutex<String>> }

impl ServerCertVerifier for Checked {
    fn verify_server_cert(&self, end: &CertificateDer<'_>, more: &[CertificateDer<'_>], name: &ServerName<'_>, ocsp: &[u8], now: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        let f = fingerprint(end);
        let r = match &self.pin {
            Some(p) if *p == f => return Ok(ServerCertVerified::assertion()),
            Some(_) => Err(rustls::Error::General(format!("its certificate changed. The fingerprint is now {f}"))),
            None => self.normal.verify_server_cert(end, more, name, ocsp, now),
        };
        if r.is_err() { *self.seen.lock().unwrap() = f }
        r
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> { rustls::crypto::verify_tls12_signature(m, c, d, &provider().signature_verification_algorithms) }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> { rustls::crypto::verify_tls13_signature(m, c, d, &provider().signature_verification_algorithms) }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { provider().signature_verification_algorithms.supported_schemes() }
}
