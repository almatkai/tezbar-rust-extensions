//! The connection to a Hue Bridge in the home network.
//!
//! A bridge shows a certificate it made itself, so no authority can vouch for it. Its fingerprint is
//! remembered when the bridge is met for the first time, before any key is sent, and from then on only
//! a bridge with this certificate gets the key. No other host is ever checked this way.
use crate::kit::{self, text, Fault};
use reqwest::Method;
use serde_json::Value;
use std::time::Duration;
use tokio::{sync::Mutex, time::Instant};
use url::Url;

const LIMIT: usize = 4 * 1024 * 1024;

pub struct Answer {
    pub status: u16,
    body: Vec<u8>,
    /// The fingerprint of the certificate the bridge showed.
    pub pin: String,
}

impl Answer {
    pub fn json(&self) -> Result<Value, Fault> {
        serde_json::from_slice(&self.body).map_err(|_| kit::unreadable("The Hue Bridge"))
    }
}

/// The host of a bridge: an address or a name in the user's own network, and nothing else.
pub fn host(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let url = Url::parse(&format!("https://{raw}/")).ok()?;
    let host = url.host_str()?.to_owned();
    // Anything besides the host, such as a port, a path or a name, would show here.
    (host.eq_ignore_ascii_case(raw) && kit::at_home(&url, true)).then_some(host)
}

pub fn valid_key(key: &str) -> bool {
    (1..=200).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic())
}

pub fn changed() -> Fault {
    Fault::titled(
        "The Bridge Has Changed",
        "The Hue Bridge at this address shows another certificate than before, so your key was not sent to it. If you reset or replaced the bridge, run Setup Hue Bridge again.",
    )
}

fn absent(slow: bool) -> Fault {
    let title = "Bridge Not Reached";
    if slow {
        return Fault::titled(title, "The Hue Bridge took too long to answer.");
    }
    Fault::titled(title, "Make sure the address of the Hue Bridge is correct and that you are on the same network.")
}

/// A bridge answers with an error when it is asked too often, so requests keep a distance.
async fn wait_for_turn() {
    static NEXT: Mutex<Option<Instant>> = Mutex::const_new(None);
    let mut next = NEXT.lock().await;
    if let Some(next) = *next {
        tokio::time::sleep_until(next).await;
    }
    *next = Some(Instant::now() + Duration::from_millis(if cfg!(feature = "fixture-network") { 5 } else { 200 }));
}

pub struct Bridge {
    pub host: String,
    pub pin: Option<String>,
    pub key: String,
}

impl Bridge {
    /// Sends one request. Without a known certificate no key goes along.
    pub async fn send(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Answer, Fault> {
        wait_for_turn().await;
        let key = self.pin.is_some().then_some(self.key.as_str()).filter(|key| !key.is_empty());
        exchange(&self.host, self.pin.as_deref(), method, path, key, body).await
    }

    /// A bridge says without any key who it is. Hands back its certificate's fingerprint.
    pub async fn meet(&self) -> Result<String, Fault> {
        let answer = self.send(Method::GET, "/api/config", None).await?;
        let known = answer.status == 200 && !text(&answer.json().unwrap_or_default(), "bridgeid").is_empty();
        if known { Ok(answer.pin) } else { Err(Fault::titled("Not a Hue Bridge", "The device at this address does not answer like a Hue Bridge. Check the address.")) }
    }

    /// The `data` of an answer, or what the bridge has against the request.
    fn judged(answer: Answer) -> Result<Vec<Value>, Fault> {
        let mut value = answer.json().unwrap_or_default();
        let said = tezbar_port_kit::ui::clean_line(text(&value["errors"][0], "description"), 300);
        if matches!(answer.status, 401 | 403) {
            return Err(Fault::titled("Key Refused", "The Hue Bridge does not accept the key. Run Setup Hue Bridge again, or check the key in the extension settings."));
        }
        if !said.is_empty() {
            return Err(Fault::titled("The Bridge Refused", said));
        }
        if !(200..300).contains(&answer.status) {
            return Err(Fault::titled("The Bridge Refused", format!("It answered with HTTP {}.", answer.status)));
        }
        match value.get_mut("data").map(Value::take) {
            Some(Value::Array(data)) => Ok(data),
            _ => Err(kit::unreadable("The Hue Bridge")),
        }
    }

    /// All resources of a kind. A read is repeated once when the bridge is busy.
    pub async fn all(&self, kind: &str) -> Result<Vec<Value>, Fault> {
        let path = format!("/clip/v2/resource/{kind}");
        let mut answer = self.send(Method::GET, &path, None).await?;
        if matches!(answer.status, 429 | 503) {
            tokio::time::sleep(Duration::from_millis(if cfg!(feature = "fixture-network") { 5 } else { 1000 })).await;
            answer = self.send(Method::GET, &path, None).await?;
        }
        Self::judged(answer)
    }

    /// Changes a resource. Sent once.
    pub async fn change(&self, kind: &str, id: &str, body: &Value) -> Result<(), Fault> {
        Self::judged(self.send(Method::PUT, &format!("/clip/v2/resource/{kind}/{id}"), Some(body)).await?).map(|_| ())
    }
}

/// Test builds talk to the stand-in on this computer, which has no certificate.
#[cfg(feature = "fixture-network")]
async fn exchange(host: &str, pin: Option<&str>, method: Method, path: &str, key: Option<&str>, body: Option<&Value>) -> Result<Answer, Fault> {
    use tezbar_port_kit::web::{Body, Request};
    let mut request = Request::new(method, format!("https://{host}{path}")).limit(LIMIT);
    if let Some(key) = key {
        request = request.header("hue-application-key", key);
    }
    if let Some(body) = body {
        request = request.body(Body::Json(body.clone()));
    }
    let reply = request.send().await.map_err(|error| absent(error.contains("too long")))?;
    let shown = reply.header("x-fixture-certificate").unwrap_or("first").to_owned();
    if pin.is_some_and(|pin| pin != shown) {
        return Err(changed());
    }
    Ok(Answer { status: reply.status, body: reply.body, pin: shown })
}

#[cfg(not(feature = "fixture-network"))]
async fn exchange(host: &str, pin: Option<&str>, method: Method, path: &str, key: Option<&str>, body: Option<&Value>) -> Result<Answer, Fault> {
    let check = std::sync::Arc::new(pinned::Check::new(pin));
    let client = pinned::client(check.clone())?;
    let mut request = client.request(method, format!("https://{host}{path}")).timeout(Duration::from_secs(15));
    if let Some(key) = key {
        request = request.header("hue-application-key", key);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let lost = |error: reqwest::Error| if check.mismatch() { changed() } else { absent(error.is_timeout()) };
    let mut response = request.send().await.map_err(lost)?;
    let status = response.status().as_u16();
    let mut body = vec![];
    while let Some(chunk) = response.chunk().await.map_err(lost)? {
        if body.len() + chunk.len() > LIMIT {
            return Err(Fault::titled("Too Much", "The Hue Bridge sent too much at once."));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Answer { status, body, pin: check.shown().ok_or_else(|| absent(false))? })
}

#[cfg(any(test, not(feature = "fixture-network")))]
#[allow(deprecated, reason = "ring lacks post-quantum key exchange, which no Hue bridge offers either")]
mod pinned {
    use super::Fault;
    use rustls::{
        client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        crypto::{ring::default_provider, verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms},
        pki_types::{CertificateDer, ServerName, UnixTime},
        CertificateError, DigitallySignedStruct, Error, SignatureScheme,
    };
    use std::{
        sync::{Arc, Mutex, MutexGuard},
        time::Duration,
    };

    /// Accepts the certificate with the known fingerprint, or, when none is known yet, notes the
    /// one that is shown. That the other side really owns the certificate is checked in both cases.
    #[derive(Debug)]
    pub struct Check {
        expected: Option<String>,
        shown: Mutex<Option<String>>,
        algorithms: WebPkiSupportedAlgorithms,
    }

    pub fn fingerprint(certificate: &[u8]) -> String {
        ring::digest::digest(&ring::digest::SHA256, certificate).as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
    }

    impl Check {
        pub fn new(expected: Option<&str>) -> Self {
            Self { expected: expected.map(str::to_owned), shown: Mutex::new(None), algorithms: default_provider().signature_verification_algorithms }
        }

        fn noted(&self) -> MutexGuard<'_, Option<String>> {
            self.shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
        }

        pub fn shown(&self) -> Option<String> {
            self.noted().clone()
        }

        pub fn mismatch(&self) -> bool {
            self.expected.is_some() && self.noted().as_ref().is_some_and(|shown| Some(shown) != self.expected.as_ref())
        }
    }

    impl ServerCertVerifier for Check {
        fn verify_server_cert(&self, certificate: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, Error> {
            let shown = fingerprint(certificate);
            *self.noted() = Some(shown);
            if self.mismatch() {
                return Err(Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure));
            }
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(&self, message: &[u8], certificate: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
            verify_tls12_signature(message, certificate, signed, &self.algorithms)
        }

        fn verify_tls13_signature(&self, message: &[u8], certificate: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
            verify_tls13_signature(message, certificate, signed, &self.algorithms)
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.algorithms.supported_schemes()
        }
    }

    pub fn client(check: Arc<Check>) -> Result<reqwest::Client, Fault> {
        let failed = "The secure connection could not be prepared";
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(default_provider())).with_safe_default_protocol_versions().map_err(|_| failed)?;
        let tls = tls.dangerous().with_custom_certificate_verifier(check).with_no_client_auth();
        let client = reqwest::Client::builder().use_preconfigured_tls(tls).no_proxy().redirect(reqwest::redirect::Policy::none());
        Ok(client.https_only(true).connect_timeout(Duration::from_secs(5)).user_agent("Tezbar-Extension/0.1").build().map_err(|_| failed)?)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_the_known_certificate_is_accepted() {
            let name = ServerName::try_from("192.168.1.2").unwrap();
            let shows = |check: &Check, certificate: &'static [u8]| check.verify_server_cert(&CertificateDer::from(certificate), &[], &name, &[], UnixTime::now()).is_ok();
            let first = Check::new(None);
            assert!(shows(&first, b"bridge") && !first.mismatch());
            let pin = first.shown().unwrap();
            assert_eq!(pin, fingerprint(b"bridge"));
            assert_eq!(pin.len(), 64);
            let known = Check::new(Some(&pin));
            assert!(shows(&known, b"bridge") && !known.mismatch());
            assert!(!shows(&known, b"other") && known.mismatch());
            assert!(client(Arc::new(known)).is_ok());
        }

        fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
            let body = parts.concat();
            let mut out = vec![tag];
            if body.len() < 128 {
                out.push(body.len() as u8);
            } else if body.len() < 256 {
                out.extend([0x81, body.len() as u8]);
            } else {
                out.push(0x82);
                out.extend((body.len() as u16).to_be_bytes());
            }
            out.extend(body);
            out
        }

        /// A new key and a certificate it made for itself, like the one of a bridge.
        fn own_certificate() -> (Vec<u8>, Vec<u8>) {
            use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
            let random = ring::rand::SystemRandom::new();
            let private = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random).unwrap();
            let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, private.as_ref(), &random).unwrap();
            let signature = der(0x30, &[&[6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2]]);
            let curve = der(0x30, &[&[6, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1], &[6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7]]);
            let public = der(0x30, &[&curve, &der(3, &[&[0], pair.public_key().as_ref()])]);
            let valid = der(0x30, &[&der(0x17, &[b"250101000000Z"]), &der(0x17, &[b"400101000000Z"])]);
            let body = der(0x30, &[&[0xa0, 3, 2, 1, 2], &[2, 1, 5], &signature, &der(0x30, &[]), &valid, &der(0x30, &[]), &public]);
            let signed = pair.sign(&random, &body).unwrap();
            (der(0x30, &[&body, &signature, &der(3, &[&[0], signed.as_ref()])]), private.as_ref().to_vec())
        }

        #[derive(Debug)]
        struct Shows(Arc<rustls::sign::CertifiedKey>);

        impl rustls::server::ResolvesServerCert for Shows {
            fn resolve(&self, _: rustls::server::ClientHello<'_>) -> Option<Arc<rustls::sign::CertifiedKey>> {
                Some(self.0.clone())
            }
        }

        /// A server on this computer that shows `certificate`, signs with `private` and answers once.
        fn serve(certificate: Vec<u8>, private: Vec<u8>) -> String {
            use std::io::{Read, Write};
            let key = rustls::crypto::ring::sign::any_ecdsa_type(&rustls::pki_types::PrivatePkcs8KeyDer::from(private).into()).unwrap();
            let shows = Shows(Arc::new(rustls::sign::CertifiedKey::new(vec![certificate.into()], key)));
            let config = rustls::ServerConfig::builder_with_provider(Arc::new(default_provider())).with_safe_default_protocol_versions().unwrap();
            let config = Arc::new(config.with_no_client_auth().with_cert_resolver(Arc::new(shows)));
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("https://{}/", listener.local_addr().unwrap());
            std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut connection = rustls::ServerConnection::new(config).unwrap();
                let mut stream = rustls::Stream::new(&mut connection, &mut socket);
                // A client that refuses the certificate leaves here.
                if stream.read(&mut [0; 4096]).is_ok_and(|length| length > 0) {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                    let _ = stream.flush();
                }
            });
            url
        }

        #[tokio::test]
        async fn a_real_connection_is_held_to_the_known_certificate() {
            let ask = |url: String, check: Arc<Check>| async move { client(check).unwrap().get(url).timeout(Duration::from_secs(20)).send().await };
            let (certificate, private) = own_certificate();
            let first = Arc::new(Check::new(None));
            assert_eq!(ask(serve(certificate.clone(), private.clone()), first.clone()).await.unwrap().status(), 200);
            let pin = first.shown().unwrap();
            assert_eq!(pin, fingerprint(&certificate));
            let known = Arc::new(Check::new(Some(&pin)));
            assert!(ask(serve(certificate.clone(), private), known).await.is_ok());

            let (other, others_key) = own_certificate();
            let known = Arc::new(Check::new(Some(&pin)));
            assert!(ask(serve(other, others_key.clone()), known.clone()).await.is_err());
            assert!(known.mismatch());
            // Someone who shows the certificate of the bridge without having its key gets nowhere.
            for known in [Check::new(Some(&pin)), Check::new(None)] {
                let known = Arc::new(known);
                assert!(ask(serve(certificate.clone(), others_key.clone()), known.clone()).await.is_err());
                assert!(!known.mismatch());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bridge_is_a_host_at_home() {
        for good in ["192.168.1.2", " 10.0.0.7 ", "philips-hue.local", "Hue", "127.0.0.1"] {
            assert!(host(good).is_some(), "{good}");
        }
        for bad in ["", "8.8.8.8", "bridge.example", "192.168.1.2:443", "192.168.1.2/x", "user@192.168.1.2", "192.168.1.2?x", "https://192.168.1.2", "192.168.1.2#", "a b"] {
            assert_eq!(host(bad), None, "{bad}");
        }
        assert!(valid_key("aB-3_x") && !valid_key("") && !valid_key("a b") && !valid_key("a\nb"));
    }
}
