//! Fetches the certificates that a server shows at the start of a TLS connection.
//!
//! A server that is not trusted is shown as well, so the check does not refuse it but remembers
//! what is wrong. After the handshake the connection is closed; nothing is ever sent through it.
use crate::kit::{lock, Fault};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::Url;

#[derive(Debug)]
pub struct Fetched {
    /// In the order of the server, its own certificate first.
    pub chain: Vec<Vec<u8>>,
    /// Why this server should not be trusted.
    pub trouble: Option<String>,
}

/// Checks a server like a browser does, but only takes notes.
#[derive(Debug)]
struct Witness {
    check: Arc<WebPkiServerVerifier>,
    seen: Mutex<Option<Fetched>>,
}

fn reason(error: &Error) -> String {
    let Error::InvalidCertificate(error) = error else { return error.to_string() };
    match error {
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => "it has expired".into(),
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => "it is not valid yet".into(),
        CertificateError::UnknownIssuer => "no known certificate authority has issued it".into(),
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => "it belongs to another address".into(),
        CertificateError::Revoked => "it was revoked".into(),
        // Among others a certificate that signs itself.
        CertificateError::Other(_) => "no known certificate authority has issued it for a server".into(),
        other => format!("the check says: {other}"),
    }
}

impl ServerCertVerifier for Witness {
    fn verify_server_cert(&self, own: &CertificateDer<'_>, others: &[CertificateDer<'_>], name: &ServerName<'_>, ocsp: &[u8], now: UnixTime) -> Result<ServerCertVerified, Error> {
        let verdict = self.check.verify_server_cert(own, others, name, ocsp, now);
        let chain = std::iter::once(own).chain(others).map(|one| one.to_vec()).collect();
        *lock(&self.seen) = Some(Fetched { chain, trouble: verdict.err().as_ref().map(reason) });
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], own: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.check.verify_tls12_signature(message, own, signed)
    }

    fn verify_tls13_signature(&self, message: &[u8], own: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.check.verify_tls13_signature(message, own, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.check.supported_verify_schemes()
    }
}

/// Host and port of what was typed: an address with or without `https://`, or only a host.
pub fn target(raw: &str) -> Option<(String, u16)> {
    let raw = raw.trim();
    let rest = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    let url = Url::parse(&format!("https://{rest}")).ok().filter(|_| !rest.is_empty() && rest.len() < 2000)?;
    let host = url.host_str()?.trim_start_matches('[').trim_end_matches(']').to_owned();
    (!host.is_empty()).then(|| (host, url.port().unwrap_or(443)))
}

/// `ring`, which the requests of this lane use as well. It is deprecated for its lack of
/// post-quantum key exchange, but no content is sent here that would need it.
#[allow(deprecated)]
fn provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

pub async fn fetch(host: &str, port: u16) -> Result<Fetched, Fault> {
    let broken = |error: String| Fault::titled("Download Failed", error);
    let provider = Arc::new(provider());
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let check = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone()).build().map_err(|error| broken(error.to_string()))?;
    let witness = Arc::new(Witness { check, seen: Mutex::new(None) });
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| broken(error.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(witness.clone())
        .with_no_client_auth();
    let name = ServerName::try_from(host.to_owned()).map_err(|_| broken("This is not the name of a server.".into()))?;
    let connect = async {
        let stream = TcpStream::connect((host, port)).await.map_err(|error| format!("{host} did not answer on port {port}: {error}"))?;
        // The end of the handshake is also the end of the connection.
        TlsConnector::from(Arc::new(config)).connect(name, stream).await.map(drop).map_err(|error| format!("The secure connection failed: {error}"))
    };
    let result = tokio::time::timeout(Duration::from_secs(15), connect).await.unwrap_or_else(|_| Err(format!("{host} did not answer on port {port} within 15 seconds.")));
    let seen = lock(&witness.seen).take();
    match (seen, result) {
        (None, Err(error)) => Err(broken(error)),
        (None, Ok(())) => Err(broken("The server showed no certificate.".into())),
        (Some(fetched), Ok(())) => Ok(fetched),
        // It did show a certificate, but the handshake did not prove that it is its own.
        (Some(Fetched { chain, trouble }), Err(error)) => {
            let unproven = format!("the server did not prove that it is its own. {error}");
            Ok(Fetched { chain, trouble: Some(trouble.map_or(unproven.clone(), |trouble| format!("{trouble}, and {unproven}"))) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_read_as_people_type_them() {
        for (raw, host, port) in [
            (" example.com ", "example.com", 443),
            ("https://example.com/a?b", "example.com", 443),
            ("http://example.com:80/", "example.com", 80),
            ("example.com:8443", "example.com", 8443),
            ("[::1]:444", "::1", 444),
            ("127.0.0.1", "127.0.0.1", 443),
            ("пример.рф", "xn--e1afmkfd.xn--p1ai", 443),
        ] {
            assert_eq!(target(raw), Some((host.to_owned(), port)), "{raw}");
        }
        for bad in ["", "https://", "a b", "a:99999", "://"] {
            assert_eq!(target(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_reasons_are_in_plain_words() {
        assert_eq!(reason(&Error::InvalidCertificate(CertificateError::Expired)), "it has expired");
        assert_eq!(reason(&Error::InvalidCertificate(CertificateError::UnknownIssuer)), "no known certificate authority has issued it");
    }
}
