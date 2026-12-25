//! The connection to Proton Mail Bridge, for IMAP and SMTP alike: lines over TLS.
//!
//! Bridge makes its own certificate, so nobody vouches for it. On this computer that is fine: nobody
//! else can answer there. Any other computer has to show the certificate the user entered in the
//! settings, and gets no password before that.
use crate::kit::Fault;
use std::{fmt::Write, future::Future, net::IpAddr, sync::{Arc, Mutex, PoisonError}, time::Duration};
use tezbar_port_kit::ui;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
};
use tokio_rustls::{
    rustls::{
        self,
        client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        crypto::CryptoProvider,
        pki_types::{CertificateDer, ServerName, UnixTime},
        DigitallySignedStruct, SignatureScheme,
    },
    TlsConnector,
};

/// Bridge speaks first on a connection that starts unencrypted, and waits on one that is encrypted
/// from the start. So silence for this long tells which of the two its settings say.
const SILENCE: Duration = Duration::from_millis(if cfg!(feature = "fixture-network") { 400 } else { 1500 });
/// The time for the greeting when encryption from the start did not work.
const PATIENCE: Duration = Duration::from_secs(10);
const LINE: u64 = 16 * 1024 * 1024;
const BRIDGE: &str = "https://proton.me/mail/bridge";

#[derive(Debug, Clone, PartialEq)]
pub struct Server {
    pub protocol: &'static str,
    pub host: String,
    pub port: u16,
    /// SHA-256 of the certificate in lower-case hexadecimal, from the settings.
    pub pin: String,
}

#[derive(Debug, PartialEq)]
pub enum Trouble {
    Unreachable,
    /// A computer elsewhere showed a certificate with this fingerprint, which is not the one in the settings.
    Stranger(String),
    Unencrypted,
    Rejected,
    /// The connection ended or stalled in the middle.
    Lost,
    /// The e-mail or the folder is not what it was when it was listed.
    Changed,
    Refused(String),
}

impl Server {
    pub fn local(&self) -> bool {
        self.host.eq_ignore_ascii_case("localhost") || self.host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
    }

    pub fn fault(&self, trouble: Trouble) -> Fault {
        let place = format!("{}:{}", self.host, self.port);
        match trouble {
            Trouble::Unreachable => Fault::setup(
                "Cannot Reach Proton Mail Bridge",
                format!("Nothing answers at {place}. Start Proton Mail Bridge, and compare the {} host and port in its mailbox details with the extension settings.", self.protocol),
            )
            .link("Get Proton Mail Bridge", BRIDGE),
            Trouble::Rejected => Fault::setup(
                "Bridge Refused the Sign-In",
                "Enter the username and password that Bridge shows in its mailbox details. That is not the password of your Proton account. Just after its start Bridge refuses everyone for up to half a minute; in that case refresh.",
            )
            .link("About Proton Mail Bridge", BRIDGE),
            Trouble::Stranger(seen) => Fault::setup(
                "Unknown Certificate",
                format!("{} is not this computer, so its certificate has to be known. It has the SHA-256 fingerprint {seen}. If that is the certificate of your Bridge, enter it in the extension settings.", self.host),
            ),
            Trouble::Unencrypted => Fault::setup("No Encrypted Connection", format!("{place} offers no encryption that this extension can use. The password was not sent.")),
            Trouble::Lost => Fault::titled("Connection Lost", format!("Bridge stopped answering at {place}. Try again.")),
            Trouble::Changed => Fault::titled("Out of Date", "This e-mail is not in this folder any more. Refresh the list."),
            Trouble::Refused(reason) => Fault::titled("Bridge Refused This", if reason.is_empty() { "It gave no reason.".to_owned() } else { reason }),
        }
    }
}

/// Without an answer in time the connection counts as lost.
pub async fn within<T>(seconds: u64, work: impl Future<Output = Result<T, Trouble>>) -> Result<T, Trouble> {
    tokio::time::timeout(Duration::from_secs(seconds), work).await.unwrap_or(Err(Trouble::Lost))
}

pub trait Pipe: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Pipe for T {}

pub struct Wire {
    io: BufReader<Box<dyn Pipe>>,
    pub secure: bool,
}

impl Wire {
    pub async fn connect(server: &Server) -> Result<Self, Trouble> {
        let (wire, spoken) = Self::open(server, SILENCE).await?;
        if spoken {
            return Ok(wire);
        }
        match wire.encrypt(server).await {
            // A busy Bridge may only have been slow to speak. Its greeting then spoiled the encryption,
            // so a new connection gives it more time.
            Err(Trouble::Unencrypted) => match Self::open(server, PATIENCE).await? {
                (wire, true) => Ok(wire),
                _ => Err(Trouble::Unencrypted),
            },
            done => done,
        }
    }

    /// A connection without encryption, and whether the other side spoke within the time.
    async fn open(server: &Server, wait: Duration) -> Result<(Self, bool), Trouble> {
        let host = if server.host == "0.0.0.0" { "127.0.0.1" } else { &server.host };
        let stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect((host, server.port))).await;
        let stream = stream.map_err(|_| Trouble::Unreachable)?.map_err(|_| Trouble::Unreachable)?;
        let _ = stream.set_nodelay(true);
        let spoken = match tokio::time::timeout(wait, stream.peek(&mut [0u8; 1])).await {
            Ok(Ok(1..)) => true,
            Ok(_) => return Err(Trouble::Unreachable),
            Err(_) => false,
        };
        Ok((Self { io: BufReader::new(Box::new(stream)), secure: false }, spoken))
    }

    /// Goes on over TLS, from the start or after STARTTLS.
    pub async fn encrypt(self, server: &Server) -> Result<Self, Trouble> {
        // Whatever came before the encryption could be from somebody in between.
        if !self.io.buffer().is_empty() {
            return Err(Trouble::Unencrypted);
        }
        let provider = provider();
        let seen = Arc::<Mutex<String>>::default();
        let check = Certificate { pin: (!server.local()).then(|| server.pin.clone()), seen: seen.clone(), provider: provider.clone() };
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| Trouble::Unencrypted)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(check))
            .with_no_client_auth();
        let name = ServerName::try_from(server.host.clone()).or_else(|_| ServerName::try_from("localhost")).map_err(|_| Trouble::Unencrypted)?;
        let work = TlsConnector::from(Arc::new(config)).connect(name, self.io.into_inner());
        match tokio::time::timeout(Duration::from_secs(15), work).await {
            Ok(Ok(stream)) => Ok(Self { io: BufReader::new(Box::new(stream)), secure: true }),
            _ => {
                let seen = std::mem::take(&mut *seen.lock().unwrap_or_else(PoisonError::into_inner));
                Err(if server.local() || seen.is_empty() || seen == server.pin { Trouble::Unencrypted } else { Trouble::Stranger(seen) })
            }
        }
    }

    /// A line with its line break.
    pub async fn line(&mut self) -> Result<Vec<u8>, Trouble> {
        let mut line = vec![];
        (&mut self.io).take(LINE).read_until(b'\n', &mut line).await.map_err(|_| Trouble::Lost)?;
        if line.ends_with(b"\n") { Ok(line) } else { Err(Trouble::Lost) }
    }

    pub async fn bytes(&mut self, count: usize, into: &mut Vec<u8>) -> Result<(), Trouble> {
        let read = (&mut self.io).take(count as u64).read_to_end(into).await.map_err(|_| Trouble::Lost)?;
        if read == count { Ok(()) } else { Err(Trouble::Lost) }
    }

    pub async fn send(&mut self, bytes: &[u8]) -> Result<(), Trouble> {
        self.io.write_all(bytes).await.map_err(|_| Trouble::Lost)?;
        self.io.flush().await.map_err(|_| Trouble::Lost)
    }
}

#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn fingerprint(certificate: &[u8]) -> String {
    let hash = ring::digest::digest(&ring::digest::SHA256, certificate);
    hash.as_ref().iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// A fingerprint as the user typed it: with or without colons, in any case.
pub fn plain_fingerprint(raw: &str) -> String {
    raw.chars().filter(char::is_ascii_hexdigit).map(|c| c.to_ascii_lowercase()).collect()
}

#[derive(Debug)]
struct Certificate {
    /// What the certificate has to be. Nothing for this computer.
    pin: Option<String>,
    seen: Arc<Mutex<String>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Certificate {
    fn verify_server_cert(&self, certificate: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        let seen = fingerprint(certificate);
        let known = self.pin.as_ref().is_none_or(|pin| *pin == seen);
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = seen;
        if known { Ok(ServerCertVerified::assertion()) } else { Err(rustls::Error::General("unknown certificate".into())) }
    }

    fn verify_tls12_signature(&self, message: &[u8], certificate: &CertificateDer<'_>, signature: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, certificate, signature, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], certificate: &CertificateDer<'_>, signature: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, certificate, signature, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// A sentence of the server, without anything the user should not see.
pub fn reason(raw: &[u8], secret: &str) -> String {
    let line = ui::clean_line(&String::from_utf8_lossy(raw), 300);
    if secret.is_empty() { line } else { line.replace(secret, "…") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(host: &str) -> Server {
        Server { protocol: "IMAP", host: host.into(), port: 1143, pin: String::new() }
    }

    #[test]
    fn only_this_computer_is_trusted_without_a_fingerprint() {
        for host in ["127.0.0.1", "localhost", "LocalHost", "::1", "0.0.0.0", "127.8.0.1"] {
            assert!(server(host).local(), "{host}");
        }
        for host in ["192.168.0.2", "localhost.evil.example", "bridge.example", "127.0.0.1.example", ""] {
            assert!(!server(host).local(), "{host}");
        }
        assert_eq!(plain_fingerprint(" AB:cd 01-x"), "abcd01");
        assert_eq!(fingerprint(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn troubles_name_a_way_out() {
        let at = server("10.0.0.5");
        for trouble in [Trouble::Unreachable, Trouble::Rejected, Trouble::Stranger("ab".into()), Trouble::Unencrypted] {
            assert!(at.fault(trouble).settings);
        }
        assert!(at.fault(Trouble::Stranger("abcd".into())).message.contains("abcd"));
        assert_eq!(reason(b"NO wrong hunter2\r\n", "hunter2"), "NO wrong …");
    }

    #[tokio::test]
    async fn nobody_there() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(matches!(Wire::connect(&Server { port, ..server("127.0.0.1") }).await, Err(Trouble::Unreachable)));
    }
}
