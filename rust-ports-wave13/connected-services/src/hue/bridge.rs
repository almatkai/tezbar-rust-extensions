//! Talking to a Hue bridge on the local network.
//!
//! Bridges serve HTTPS with a certificate issued by Philips or Signify whose subject is the
//! bridge id. The usual host name check cannot work for that, so it is replaced, not dropped:
//! the certificate must chain to one of the two published roots and carry the id of the bridge
//! that was linked. When the id is not known yet, the first bridge that passes sets it.
#![cfg_attr(feature = "fixture-network", allow(dead_code))]

use crate::shared::list;
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Method;
use rustls::{
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        verify_server_cert_signed_by_trust_anchor,
    },
    crypto::{ring, verify_tls12_signature, verify_tls13_signature, CryptoProvider},
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::ParsedCertificate,
    CertificateError, ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme,
};
use serde_json::{json, Value};
use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tezbar_port_kit::{ui, web};

/// "root-bridge" by Philips Hue, then "Hue Root CA 01" by Signify Hue.
const ROOTS: [&str; 2] = [
    concat!(
        "MIICMjCCAdigAwIBAgIUO7FSLbaxikuXAljzVaurLXWmFw4wCgYIKoZIzj0EAwIwOTELMAkGA1UEBhMCTkwxFDASBgNVBAoMC1Bo",
        "aWxpcHMgSHVlMRQwEgYDVQQDDAtyb290LWJyaWRnZTAiGA8yMDE3MDEwMTAwMDAwMFoYDzIwMzgwMTE5MDMxNDA3WjA5MQswCQYD",
        "VQQGEwJOTDEUMBIGA1UECgwLUGhpbGlwcyBIdWUxFDASBgNVBAMMC3Jvb3QtYnJpZGdlMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcD",
        "QgAEjNw2tx2AplOf9x86aTdvEcL1FU65QDxziKvBpW9XXSIcibAeQiKxegpq8Exbr9v6LBnYbna2VcaK0G22jOKkTqOBuTCBtjAP",
        "BgNVHRMBAf8EBTADAQH/MA4GA1UdDwEB/wQEAwIBhjAdBgNVHQ4EFgQUZ2ONTFrDT6o8ItRnKfqWKnHFGmQwdAYDVR0jBG0wa4AU",
        "Z2ONTFrDT6o8ItRnKfqWKnHFGmShPaQ7MDkxCzAJBgNVBAYTAk5MMRQwEgYDVQQKDAtQaGlsaXBzIEh1ZTEUMBIGA1UEAwwLcm9v",
        "dC1icmlkZ2WCFDuxUi22sYpLlwJY81Wrqy11phcOMAoGCCqGSM49BAMCA0gAMEUCIEBYYEOsa07TH7E5MJnGw557lVkORgit2Rm1",
        "h3B2sFgDAiEA1Fj/C3AN5psFMjo0//mrQebo0eKd3aWRx+pQY08mk48=",
    ),
    concat!(
        "MIIBzDCCAXOgAwIBAgICEAAwCgYIKoZIzj0EAwIwPDELMAkGA1UEBhMCTkwxFDASBgNVBAoMC1NpZ25pZnkgSHVlMRcwFQYDVQQD",
        "DA5IdWUgUm9vdCBDQSAwMTAgFw0yNTAyMjUwMDAwMDBaGA8yMDUwMTIzMTIzNTk1OVowPDELMAkGA1UEBhMCTkwxFDASBgNVBAoM",
        "C1NpZ25pZnkgSHVlMRcwFQYDVQQDDA5IdWUgUm9vdCBDQSAwMTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABFfOO0jfSAUXGQ9k",
        "jEDzyBrcMQ3ItyA5krE+cyvb1Y3xFti7KlAad8UOnAx0FBLn7HZrlmIwm1QnX0fK3LPM13mjYzBhMB0GA1UdDgQWBBTF1pSpsCAS",
        "X/z0VHLigxU2CAaqoTAfBgNVHSMEGDAWgBTF1pSpsCASX/z0VHLigxU2CAaqoTAPBgNVHRMBAf8EBTADAQH/MA4GA1UdDwEB/wQE",
        "AwIBBjAKBggqhkjOPQQDAgNHADBEAiAk7duT+IHbOGO4UUuGLAEpyYejGZK9Z7V9oSfnvuQ5BQIgIYSgwwxHXm73/JgcU9lAM6c8",
        "Bmu3UE3kBIUwBs1qXFw=",
    ),
];

#[derive(Debug)]
pub enum Fail {
    /// The bridge does not know the key.
    Unlinked,
    Unreachable,
    Refused(String),
}

impl Fail {
    pub fn text(self) -> String {
        match self {
            Self::Unlinked => "The bridge no longer accepts the saved link.".into(),
            Self::Unreachable => "The Hue bridge did not answer. Check that it has power and is on the same network.".into(),
            Self::Refused(text) => text,
        }
    }
}

pub fn is_bridge_id(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// An IP address or a plain host name; nothing that could change the rest of the URL.
pub fn address(raw: &str) -> Option<String> {
    let raw = raw.trim().trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/');
    match raw.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => Some(ip.to_string()),
        Ok(IpAddr::V6(ip)) => Some(format!("[{ip}]")),
        Err(_) => {
            let plain = raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
            let named = raw.bytes().any(|b| b.is_ascii_alphabetic());
            (plain && named && raw.len() <= 253 && !raw.starts_with('.')).then(|| raw.to_owned())
        }
    }
}

/// One element of a DER structure: tag, content, and what follows it.
fn element(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = data.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = match first {
        0..=0x7f => (usize::from(first), rest),
        0x81..=0x83 => {
            let (bytes, rest) = rest.split_at_checked(usize::from(first & 0x7f))?;
            (bytes.iter().fold(0, |n, b| (n << 8) | usize::from(*b)), rest)
        }
        _ => return None,
    };
    let (content, rest) = rest.split_at_checked(length)?;
    Some((tag, content, rest))
}

/// The common name in a certificate's subject. None if there is not exactly one.
fn common_name(certificate: &[u8]) -> Option<String> {
    const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
    let (_, certificate, _) = element(certificate)?;
    let (_, mut fields, _) = element(certificate)?;
    if fields.first() == Some(&0xa0) {
        fields = element(fields)?.2;
    }
    // Serial number, algorithm, issuer and validity come before the subject.
    for _ in 0..4 {
        fields = element(fields)?.2;
    }
    let (_, mut subject, _) = element(fields)?;
    let mut found = None;
    while !subject.is_empty() {
        let (_, mut set, rest) = element(subject)?;
        subject = rest;
        while !set.is_empty() {
            let (_, pair, rest) = element(set)?;
            set = rest;
            let (_, kind, value) = element(pair)?;
            if kind == COMMON_NAME {
                let (_, name, _) = element(value)?;
                if found.replace(String::from_utf8(name.to_vec()).ok()?).is_some() {
                    return None;
                }
            }
        }
    }
    found
}

#[derive(Default, Debug)]
struct Seen {
    id: String,
    problem: Option<String>,
}

#[derive(Debug)]
struct BridgeCertificate {
    roots: RootCertStore,
    provider: Arc<CryptoProvider>,
    seen: Arc<Mutex<Seen>>,
}

impl BridgeCertificate {
    fn check(&self, leaf: &CertificateDer<'_>, chain: &[CertificateDer<'_>], now: UnixTime) -> Result<(), (Error, String)> {
        const UNTRUSTED: &str = "The device at this address does not prove that it is a Hue bridge. \
            A very old bridge needs a software update in the Hue app first.";
        let algorithms = self.provider.signature_verification_algorithms.all;
        let parsed = ParsedCertificate::try_from(leaf).map_err(|e| (e, UNTRUSTED.to_owned()))?;
        verify_server_cert_signed_by_trust_anchor(&parsed, &self.roots, chain, now, algorithms)
            .map_err(|e| (e, UNTRUSTED.to_owned()))?;
        let mismatch = |text: &str| (Error::InvalidCertificate(CertificateError::NotValidForName), text.to_owned());
        let id = common_name(leaf).filter(|id| is_bridge_id(id)).ok_or_else(|| mismatch(UNTRUSTED))?.to_lowercase();
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.id.is_empty() {
            seen.id = id;
        } else if seen.id != id {
            return Err(mismatch("A different Hue bridge answered at this address. Unlink the bridge to link this one instead."));
        }
        Ok(())
    }
}

impl ServerCertVerifier for BridgeCertificate {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.check(leaf, chain, now).map(|()| ServerCertVerified::assertion()).map_err(|(error, text)| {
            self.seen.lock().unwrap_or_else(|e| e.into_inner()).problem = Some(text);
            error
        })
    }

    fn verify_tls12_signature(&self, message: &[u8], leaf: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, leaf, signed, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], leaf: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, leaf, signed, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// The provider reqwest uses too. It is marked deprecated for lacking post-quantum key exchange,
/// which Hue bridges do not offer either.
#[allow(deprecated)]
fn tls_provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

fn root_store(roots: &[&str]) -> Result<RootCertStore, String> {
    let mut store = RootCertStore::empty();
    for root in roots {
        let der = STANDARD.decode(root).map_err(|_| "Damaged root certificate")?;
        store.add(CertificateDer::from(der)).map_err(|_| "Damaged root certificate")?;
    }
    Ok(store)
}

pub struct Bridge {
    pub ip: String,
    pub key: String,
    seen: Arc<Mutex<Seen>>,
    client: reqwest::Client,
}

impl Bridge {
    pub fn new(ip: &str, id: &str, key: &str) -> Result<Self, String> {
        Self::with_roots(ip, id, key, &ROOTS)
    }

    fn with_roots(ip: &str, id: &str, key: &str, roots: &[&str]) -> Result<Self, String> {
        const FAILED: &str = "Could not start the secure connection";
        let seen = Arc::new(Mutex::new(Seen { id: id.to_lowercase(), problem: None }));
        let provider = tls_provider();
        let verifier = BridgeCertificate { roots: root_store(roots)?, provider: provider.clone(), seen: seen.clone() };
        let tls = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| FAILED)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        let client = reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| FAILED)?;
        Ok(Self { ip: ip.to_owned(), key: key.to_owned(), seen, client })
    }

    /// The bridge id: given, or read from a verified certificate.
    pub fn id(&self) -> String {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).id.clone()
    }

    #[cfg(not(feature = "fixture-network"))]
    async fn exchange(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(u16, Vec<u8>), Fail> {
        let mut request = self.client.request(method, format!("https://{}{path}", self.ip));
        if !self.key.is_empty() {
            request = request.header("hue-application-key", &self.key);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let mut response = match request.send().await {
            Ok(response) => response,
            Err(_) => {
                let problem = self.seen.lock().unwrap_or_else(|e| e.into_inner()).problem.take();
                return Err(problem.map_or(Fail::Unreachable, Fail::Refused));
            }
        };
        let status = response.status().as_u16();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Fail::Unreachable)? {
            if bytes.len() + chunk.len() > web::JSON_LIMIT {
                return Err(Fail::Refused("The bridge sent too much data.".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((status, bytes))
    }

    /// Tests only: the same requests through the shared client to the local server.
    #[cfg(feature = "fixture-network")]
    async fn exchange(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(u16, Vec<u8>), Fail> {
        let mut request = web::Request::new(method, format!("https://{}{path}", self.ip));
        if !self.key.is_empty() {
            request = request.header("hue-application-key", &*self.key);
        }
        if let Some(body) = body {
            request = request.body(web::Body::Json(body.clone()));
        }
        request.send().await.map(|r| (r.status, r.body)).map_err(|_| Fail::Unreachable)
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Vec<Value>, Fail> {
        let mut turn = 0;
        let (status, bytes) = loop {
            let (status, bytes) = self.exchange(method.clone(), path, body.as_ref()).await?;
            turn += 1;
            // The bridge handles about ten commands a second and says so when there are more.
            if !matches!(status, 429 | 503) || turn > 3 {
                break (status, bytes);
            }
            tokio::time::sleep(Duration::from_millis(250 * turn)).await;
        };
        let reply = serde_json::from_slice::<Value>(&bytes).ok();
        let errors: Vec<String> = reply
            .iter()
            .flat_map(|r| list(&r["errors"]))
            .map(|e| ui::clean_line(ui::text(e, "description"), 300))
            // Sent for a group that is off or partly unreachable, although the change is accepted.
            .filter(|e| !e.contains("soft off") && !e.contains("may not have effect"))
            .collect();
        match status {
            200..=299 if errors.is_empty() => match reply {
                Some(Value::Object(mut reply)) => match reply.remove("data") {
                    Some(Value::Array(data)) => Ok(data),
                    _ => Err(Fail::Refused("The bridge answered in an unexpected format.".into())),
                },
                _ => Err(Fail::Refused("The bridge answered in an unexpected format.".into())),
            },
            401 | 403 => Err(Fail::Unlinked),
            429 | 503 => Err(Fail::Refused("The bridge is busy. Try again in a moment.".into())),
            404 => Err(Fail::Refused("The bridge does not support this. It may need a software update in the Hue app.".into())),
            _ if !errors.is_empty() => Err(Fail::Refused(format!("The bridge answered: {}", errors.join(" ")))),
            status => Err(Fail::Refused(format!("The bridge answered with HTTP {status}."))),
        }
    }

    pub async fn get(&self, kind: &str) -> Result<Vec<Value>, Fail> {
        self.call(Method::GET, &format!("/clip/v2/resource/{kind}"), None).await
    }

    pub async fn put(&self, kind: &str, id: &str, body: Value) -> Result<(), Fail> {
        let id = tezbar_extension_sdk::encode_component(id);
        self.call(Method::PUT, &format!("/clip/v2/resource/{kind}/{id}"), Some(body)).await.map(|_| ())
    }

    /// Asks for a key. `None` means the button on the bridge has not been pressed yet.
    pub async fn pair(&self) -> Result<Option<String>, Fail> {
        let (_, bytes) = self.exchange(Method::POST, "/api", Some(&json!({"devicetype": "tezbar#desktop"}))).await?;
        let reply: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Fail::Refused("The device at this address did not answer like a Hue bridge.".into()))?;
        if let Some(key) = reply[0]["success"]["username"].as_str().filter(|k| !k.is_empty()) {
            return Ok(Some(key.to_owned()));
        }
        match reply[0]["error"]["type"].as_u64() {
            Some(101) => Ok(None),
            _ => Err(Fail::Refused("The bridge refused to be linked.".into())),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub ip: String,
    pub id: String,
}

fn found_online(reply: &Value) -> Vec<Found> {
    list(reply)
        .iter()
        .filter_map(|b| {
            let id = ui::text(b, "id");
            Some(Found {
                ip: address(ui::text(b, "internalipaddress"))?,
                id: if is_bridge_id(id) { id.to_lowercase() } else { String::new() },
            })
        })
        .collect()
}

/// Reads an answer to the local query: the sender is the bridge, its text record has the id.
fn found_nearby(packet: &[u8], from: SocketAddr) -> Option<Found> {
    const ID: &[u8] = b"bridgeid=";
    packet.windows(4).any(|w| w == b"_hue").then_some(())?;
    let at = packet.windows(ID.len()).position(|w| w.eq_ignore_ascii_case(ID))? + ID.len();
    let id = std::str::from_utf8(packet.get(at..at + 16)?).ok().filter(|id| is_bridge_id(id))?;
    Some(Found { ip: address(&from.ip().to_string())?, id: id.to_lowercase() })
}

/// Asks the local network for `_hue._tcp.local` and collects answers for a moment.
async fn nearby(target: SocketAddr, wait: Duration) -> std::io::Result<Vec<Found>> {
    const QUERY: &[u8] = b"\0\0\0\0\0\x01\0\0\0\0\0\0\x04_hue\x04_tcp\x05local\0\0\x0c\0\x01";
    let socket = tokio::net::UdpSocket::bind("0.0.0.0:0").await?;
    socket.send_to(QUERY, target).await?;
    let mut all: Vec<Found> = vec![];
    let mut buffer = [0; 4096];
    let until = tokio::time::Instant::now() + wait;
    while let Ok(Ok((length, from))) = tokio::time::timeout_at(until, socket.recv_from(&mut buffer)).await {
        if let Some(bridge) = buffer.get(..length).and_then(|packet| found_nearby(packet, from)) {
            if !all.contains(&bridge) {
                all.push(bridge);
            }
        }
    }
    Ok(all)
}

/// Finds bridges: first through Philips' discovery service, then on the local network.
pub async fn discover() -> Result<Vec<Found>, String> {
    let online = web::Request::get("https://discovery.meethue.com/").json().await;
    let found = online.as_ref().map(found_online).unwrap_or_default();
    if !found.is_empty() {
        return Ok(found);
    }
    let local = match cfg!(feature = "fixture-network") {
        true => vec![],
        false => nearby(([224, 0, 0, 251], 5353).into(), Duration::from_millis(1500)).await.unwrap_or_default(),
    };
    match (local.is_empty(), online) {
        (true, Err(reason)) => Err(reason),
        _ => Ok(local),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{pki_types::PrivateKeyDer, ServerConfig, ServerConnection};
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };

    // Made for these tests. LEAF and SELF_SIGNED are for bridge 001788fffe123456.
    const ROOT: &str = "MIIBazCCARGgAwIBAgICEjQwCgYIKoZIzj0EAwIwNDELMAkGA1UEBhMCTkwxETAPBgNVBAoMCFRlc3QgSHVlMRIwEAYDVQQDDAl0ZXN0LXJvb3QwHhcNMTcwMTAxMDAwMDAwWhcNNDkwMTAxMDAwMDAwWjA0MQswCQYDVQQGEwJOTDERMA8GA1UECgwIVGVzdCBIdWUxEjAQBgNVBAMMCXRlc3Qtcm9vdDBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABA+cGNB0ZdubE97fGz7bixIAQnEneroqZkKgNVFt773/TYQcju/Oq27cySqoAMyzdkN2m0pRe2Vn3MEgvsOGasejEzARMA8GA1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIgJSMZM4M4TfbsLapoZYUVtJ+q25lGLsYr8Fewb+HZBG8CIQDrWye0PrlqrKZB7r7eHLofCiQRZgkIm8s7z5fMb61TGA==";
    const LEAF: &str = "MIIBhDCCASqgAwIBAgICVngwCgYIKoZIzj0EAwIwNDELMAkGA1UEBhMCTkwxETAPBgNVBAoMCFRlc3QgSHVlMRIwEAYDVQQDDAl0ZXN0LXJvb3QwHhcNMTcwMTAxMDAwMDAwWhcNNDkwMTAxMDAwMDAwWjA7MQswCQYDVQQGEwJOTDERMA8GA1UECgwIVGVzdCBIdWUxGTAXBgNVBAMMEDAwMTc4OGZmZmUxMjM0NTYwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAT8vrpHowkyv+6/iqtUHz23OGmMWPW+Bab3oAb0DePusP8xW8FEwsXuaRuB7eS+qZJSjTEHLtCNM5TaRV/ixvMooyUwIzAMBgNVHRMBAf8EAjAAMBMGA1UdJQQMMAoGCCsGAQUFBwMBMAoGCCqGSM49BAMCA0gAMEUCID8NhhVJAC5LnkttkX9aSMQ+r3YiwftS7XbDEhpw+YrJAiEA9JqhPnRsh8DczxeCkVX2Y/lpKagpH/zT8PUnU2Pb9AE=";
    const LEAF_KEY: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg1uGoC+4SBxg4USATVTpziqVL6Ie8NnE5djq50NzfNtehRANCAAT8vrpHowkyv+6/iqtUHz23OGmMWPW+Bab3oAb0DePusP8xW8FEwsXuaRuB7eS+qZJSjTEHLtCNM5TaRV/ixvMo";
    const SELF_SIGNED: &str = "MIIBizCCATGgAwIBAgICVngwCgYIKoZIzj0EAwIwOzELMAkGA1UEBhMCTkwxETAPBgNVBAoMCFRlc3QgSHVlMRkwFwYDVQQDDBAwMDE3ODhmZmZlMTIzNDU2MB4XDTE3MDEwMTAwMDAwMFoXDTQ5MDEwMTAwMDAwMFowOzELMAkGA1UEBhMCTkwxETAPBgNVBAoMCFRlc3QgSHVlMRkwFwYDVQQDDBAwMDE3ODhmZmZlMTIzNDU2MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEcAnmV4Gxc1ixA0QNmk7/UEYKP0Zm1vcsS3VAjE4uLttgRB5yuUJ++SrerZjt3X94EPQQszxXnLH7u2PKSiDD6qMlMCMwDAYDVR0TAQH/BAIwADATBgNVHSUEDDAKBggrBgEFBQcDATAKBggqhkjOPQQDAgNIADBFAiAf9q+Hlbk4ygDapVKH+c2WXOXbwRslmfISmtNGSl7+MQIhALmx7V1sfkbnT45cM3VKNEwFYuY4U/rN9Je3kn4U6sum";
    const SELF_SIGNED_KEY: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgEmnCV1ChpvOYO6xtgDYkKuylOnbuf4gYgajtzHTmK26hRANCAARwCeZXgbFzWLEDRA2aTv9QRgo/RmbW9yxLdUCMTi4u22BEHnK5Qn75Kt6tmO3df3gQ9BCzPFecsfu7Y8pKIMPq";
    const ID: &str = "001788fffe123456";

    /// An HTTPS server on this computer that answers every request with an empty list.
    fn serve(certificate: &str, key: &str) -> String {
        let certificate = CertificateDer::from(STANDARD.decode(certificate).unwrap());
        let key = PrivateKeyDer::try_from(STANDARD.decode(key).unwrap()).unwrap();
        let config = ServerConfig::builder_with_provider(tls_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)
            .unwrap();
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let Ok(connection) = ServerConnection::new(config.clone()) else { return };
                let mut stream = rustls::StreamOwned::new(connection, socket);
                let mut buffer = [0; 4096];
                if stream.read(&mut buffer).is_ok_and(|n| n > 0) {
                    let body = "{\"errors\":[],\"data\":[]}";
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = stream.write_all((head + body).as_bytes());
                    let _ = stream.flush();
                    stream.conn.send_close_notify();
                    let _ = stream.flush();
                }
            }
        });
        address
    }

    #[cfg(not(feature = "fixture-network"))]
    #[tokio::test]
    async fn the_linked_bridge_is_accepted_and_an_unknown_id_is_learned() {
        let at = serve(LEAF, LEAF_KEY);
        let known = Bridge::with_roots(&at, "001788FFFE123456", "k", &[ROOT]).unwrap();
        assert!(known.get("light").await.unwrap().is_empty());
        let fresh = Bridge::with_roots(&at, "", "", &[ROOT]).unwrap();
        fresh.get("light").await.unwrap();
        assert_eq!(fresh.id(), ID);
    }

    #[cfg(not(feature = "fixture-network"))]
    #[tokio::test]
    async fn other_bridges_and_foreign_certificates_are_refused() {
        let at = serve(LEAF, LEAF_KEY);
        let refused = |fail: Fail| match fail {
            Fail::Refused(text) => text,
            other => panic!("{other:?}"),
        };
        let other = Bridge::with_roots(&at, "001788fffe000000", "k", &[ROOT]).unwrap();
        assert!(refused(other.get("light").await.unwrap_err()).contains("different Hue bridge"));
        let philips = Bridge::new(&at, ID, "k").unwrap();
        assert!(refused(philips.get("light").await.unwrap_err()).contains("does not prove"));
        let at = serve(SELF_SIGNED, SELF_SIGNED_KEY);
        let own = Bridge::with_roots(&at, ID, "k", &[ROOT]).unwrap();
        assert!(refused(own.get("light").await.unwrap_err()).contains("does not prove"));
    }

    #[test]
    fn certificates_are_read_and_damaged_ones_are_not() {
        let name = |text: &str| common_name(&STANDARD.decode(text).unwrap());
        assert_eq!(root_store(&ROOTS).unwrap().len(), 2);
        assert_eq!(name(ROOTS[0]).as_deref(), Some("root-bridge"));
        assert_eq!(name(ROOTS[1]).as_deref(), Some("Hue Root CA 01"));
        let leaf = STANDARD.decode(LEAF).unwrap();
        assert_eq!(common_name(&leaf).as_deref(), Some(ID));
        for length in 0..120 {
            assert_eq!(common_name(&leaf[..length]), None);
        }
        assert_eq!(common_name(&[0x30, 0xff, 1, 2]), None);
    }

    #[test]
    fn addresses_cannot_smuggle_a_path() {
        assert_eq!(address(" https://192.168.1.4/ ").as_deref(), Some("192.168.1.4"));
        assert_eq!(address("fe80::1").as_deref(), Some("[fe80::1]"));
        assert_eq!(address("hue.local").as_deref(), Some("hue.local"));
        for bad in ["", "{}", "1.2.3.4/evil", "a@b", "1.2.3", "a b", "\u{43c}\u{43e}\u{441}\u{442}", "x:80"] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn discovery_answers_are_checked() {
        let reply = json!([
            {"id": "001788FFFE123456", "internalipaddress": "192.168.1.4"},
            {"id": "odd", "internalipaddress": "192.168.1.5"},
            {"id": "x", "internalipaddress": "1/2"}, 5]);
        let found = found_online(&reply);
        assert_eq!(found[0], Found { ip: "192.168.1.4".into(), id: ID.into() });
        assert_eq!((found.len(), found[1].id.as_str()), (2, ""));
        assert!(found_nearby(b"_hue bridgeid=0017", ([127, 0, 0, 1], 1).into()).is_none());
    }

    #[tokio::test]
    async fn a_bridge_on_the_local_network_answers() {
        let bridge = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let at = bridge.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buffer = [0; 512];
            let (length, from) = bridge.recv_from(&mut buffer).await.unwrap();
            assert!(buffer[..length].windows(4).any(|w| w == b"_hue"));
            bridge.send_to(b"\x04_hue\x19bridgeid=001788FFFE123456\x0bmodelid=x", from).await.unwrap();
        });
        let found = nearby(at, Duration::from_millis(400)).await.unwrap();
        assert_eq!(found, [Found { ip: "127.0.0.1".into(), id: ID.into() }]);
    }
}
