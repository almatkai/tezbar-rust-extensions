//! Encrypted connections to a printer and to Bambu Cloud.
//!
//! A printer makes its own certificate, which nobody else vouches for. It is accepted, but only by
//! the connections that `Link::printer` opens, and those go to the one address the user entered.
//! Everything on the internet has to show a certificate in good order.
use crate::{kit::Fault, places};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{ring, verify_tls12_signature, verify_tls13_signature, CryptoProvider},
    pki_types::{CertificateDer, ServerName, UnixTime},
    ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme,
};
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::{client::TlsStream, TlsConnector};

pub type Stream = TlsStream<TcpStream>;
const PATIENCE: Duration = Duration::from_secs(5);

/// Takes any certificate, but still checks that the other side holds its key.
#[derive(Debug)]
struct OwnCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for OwnCertificate {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], leaf: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, leaf, signed, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], leaf: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, leaf, signed, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// The provider that reqwest uses too. It is marked deprecated for lacking post-quantum key
/// exchange, which printers do not offer either.
#[allow(deprecated)]
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

/// An IP address or a plain host name; nothing else.
pub fn address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Ok(ip) = raw.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    let plain = raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    let named = raw.bytes().any(|b| b.is_ascii_alphabetic());
    (plain && named && raw.len() <= 253 && !raw.starts_with(['.', '-'])).then(|| raw.to_owned())
}

/// Where a connection really goes. In a build for the protocol tests that is always this computer,
/// at the port that the test wrote down for it.
fn endpoint(host: &str, port: u16) -> (String, u16) {
    if !places::TEST_BUILD {
        return (host.to_owned(), port);
    }
    let map = std::fs::read(places::home().join("printer.json")).unwrap_or_default();
    let map: serde_json::Value = serde_json::from_slice(&map).unwrap_or_default();
    let local = map.get(port.to_string()).and_then(serde_json::Value::as_u64).and_then(|port| u16::try_from(port).ok());
    ("127.0.0.1".into(), local.unwrap_or(port))
}

/// Connections to one computer. They share their keys, because the file server of a printer wants
/// to recognise the second connection.
pub struct Link {
    connector: TlsConnector,
    host: String,
    who: &'static str,
}

impl Link {
    pub fn printer(host: &str) -> Result<Self, Fault> {
        Self::new(host, "The printer", true)
    }

    pub fn cloud(host: &str) -> Result<Self, Fault> {
        Self::new(host, "Bambu Cloud", places::TEST_BUILD)
    }

    fn new(host: &str, who: &'static str, own: bool) -> Result<Self, Fault> {
        let provider = provider();
        let builder = ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().map_err(|_| "The encryption could not start")?;
        let config = if own {
            builder.dangerous().with_custom_certificate_verifier(Arc::new(OwnCertificate(provider))).with_no_client_auth()
        } else {
            let mut roots = RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            builder.with_root_certificates(roots).with_no_client_auth()
        };
        Ok(Self { connector: TlsConnector::from(Arc::new(config)), host: host.to_owned(), who })
    }

    pub async fn open(&self, port: u16) -> Result<Stream, Fault> {
        let who = self.who;
        let away = || Fault::titled("Not Reachable", format!("{who} did not answer. Check that it is switched on and that both are in the same network. On a Mac, Tezbar also needs access to the local network."));
        let (host, port) = endpoint(&self.host, port);
        let socket = timeout(PATIENCE, TcpStream::connect((host.as_str(), port))).await.map_err(|_| away())?.map_err(|_| away())?;
        let _ = socket.set_nodelay(true);
        let name = ServerName::try_from(self.host.clone()).map_err(|_| Fault::titled("Check the Address", "This is not the address of a printer."))?;
        let secure = |_| Fault::titled("No Secure Connection", format!("{who} did not agree on an encrypted connection. Nothing was sent."));
        timeout(PATIENCE, self.connector.connect(name, socket)).await.map_err(|_| away())?.map_err(secure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_addresses_are_accepted() {
        assert_eq!(address(" 192.168.1.4 ").as_deref(), Some("192.168.1.4"));
        assert_eq!(address("fe80::1").as_deref(), Some("fe80::1"));
        assert_eq!(address("printer.local").as_deref(), Some("printer.local"));
        for bad in ["", "1.2.3", "1.2.3.4/x", "a@b", "a b", "принтер", "x:80", ".a", "https://a"] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn links_are_made_for_both_kinds() {
        assert!(Link::printer("192.168.1.4").is_ok() && Link::cloud("us.mqtt.bambulab.com").is_ok());
    }
}
