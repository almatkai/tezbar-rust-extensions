//! LocalSend protocol v2, the outgoing half: who we are, who is nearby, and sending files.
use crate::shared;
use base64::Engine;
use futures_util::stream;
use reqwest::{Client, Response, StatusCode};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime},
    DigitallySignedStruct, SignatureScheme,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, PoisonError,
    },
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::{
    io::AsyncReadExt,
    net::UdpSocket,
    time::{interval, sleep, timeout},
};

pub const VERSION: &str = "2.1";
const DISCOVERY_PORT: u16 = 53317;
pub const API: &str = "/api/localsend/v2";

pub fn random_id() -> String {
    let mut bytes = [0_u8; 16];
    // `fill` only fails when the operating system has no randomness at all.
    if ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes).is_err() {
        return String::new();
    }
    hex(&bytes)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn digest(bytes: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

/// The certificate that names this device. Its hash is the LocalSend fingerprint.
#[derive(Clone)]
pub struct Identity {
    pub certificate: Vec<u8>,
    pub key: Vec<u8>,
    pub fingerprint: String,
}

impl Identity {
    fn create() -> Result<Self, String> {
        let failed = |_| "A certificate for this device could not be created".to_owned();
        let mut parameters = rcgen::CertificateParams::default();
        parameters.distinguished_name = rcgen::DistinguishedName::new();
        parameters.distinguished_name.push(rcgen::DnType::CommonName, "LocalSend User");
        parameters.not_before = rcgen::date_time_ymd(2024, 1, 1);
        parameters.not_after = rcgen::date_time_ymd(2049, 12, 31);
        let key = rcgen::KeyPair::generate().map_err(failed)?;
        let certificate = parameters.self_signed(&key).map_err(failed)?;
        Ok(Self::from(certificate.der().to_vec(), key.serialize_der()))
    }

    fn from(certificate: Vec<u8>, key: Vec<u8>) -> Self {
        let fingerprint = digest(&certificate).to_uppercase();
        Self { certificate, key, fingerprint }
    }

    pub async fn load(ctx: &ExtensionContext) -> Result<Self, String> {
        let base64 = &base64::engine::general_purpose::STANDARD;
        let read = |store: &Value| {
            let part = |name| base64.decode(ui::text(store, name)).ok().filter(|b| !b.is_empty());
            Some(Self::from(part("certificate")?, part("key")?))
        };
        const STORE: &str = "localsend-identity";
        if let Some(known) = read(&sdk::read_store(ctx, STORE).await.unwrap_or_default()) {
            return Ok(known);
        }
        let fresh = Self::create()?;
        let entry = json!({"certificate": base64.encode(&fresh.certificate), "key": base64.encode(&fresh.key)});
        // Another command may have created one at the same moment; the first one stays.
        let kept = sdk::update_store(ctx, STORE, move |store| {
            if store["certificate"].is_null() {
                *store = entry;
            }
            Ok(())
        })
        .await?;
        read(&kept).ok_or_else(|| "The certificate of this device is damaged".into())
    }
}

/// The preferences, checked.
#[derive(Clone, PartialEq)]
pub struct Config {
    pub alias: String,
    model: String,
    kind: String,
    pub port: u16,
    pub https: bool,
    pub folder: PathBuf,
    pub quick_save: String,
    pub announce: bool,
    pub receive: bool,
    seconds: u64,
    group: Ipv4Addr,
    pub interface: Ipv4Addr,
}

impl Config {
    pub fn read(preferences: &Value) -> Result<Self, String> {
        let text = |key: &str| ui::clean_line(ui::text(preferences, key), 100);
        let or = |value: String, other: &str| if value.is_empty() { other.to_owned() } else { value };
        let port = or(text("httpPort"), "53318").parse().ok().filter(|port: &u16| *port >= 1024);
        let group = or(text("multicastAddress"), "224.0.0.167").parse().ok().filter(Ipv4Addr::is_multicast);
        let interface = or(text("networkInterface"), "0.0.0.0").parse().ok();
        let folder = shared::expand_home(&or(ui::text(preferences, "downloadPath").trim().to_owned(), "~/Downloads"));
        if !folder.is_absolute() {
            return Err("The download folder must be a full path".into());
        }
        let computer = ["COMPUTERNAME", "HOSTNAME"].iter().find_map(|name| std::env::var(name).ok()).unwrap_or_default();
        Ok(Self {
            alias: or(text("deviceName"), &or(ui::clean_line(&computer, 100), "Tezbar")),
            model: or(text("deviceModel"), if cfg!(windows) { "Windows" } else { "Mac" }),
            kind: or(text("deviceType"), "desktop"),
            port: port.ok_or("The HTTP port must be a number from 1024 to 65535")?,
            https: preferences["enableEncryption"] == true,
            folder,
            quick_save: or(text("quickSave"), "off"),
            announce: preferences["enableDiscovery"] != false,
            receive: preferences["enableReceive"] == true,
            seconds: text("discoveryTimeout").parse().unwrap_or(5).clamp(1, 30),
            group: group.ok_or("The multicast address must be an IPv4 multicast address, such as 224.0.0.167")?,
            interface: interface.ok_or("The network interface must be given as its IPv4 address, such as 192.168.1.5")?,
        })
    }

    /// How this device introduces itself.
    pub fn info(&self, identity: &Identity) -> Value {
        json!({
            "alias": self.alias, "version": VERSION, "deviceModel": self.model, "deviceType": self.kind,
            "fingerprint": identity.fingerprint, "port": self.port, "download": false,
            "protocol": if self.https { "https" } else { "http" },
        })
    }

    pub fn summary(&self) -> [&str; 3] {
        [&self.alias, &self.model, &self.kind]
    }
}

/// Another device. Everything in it except the address was claimed by that device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Peer {
    pub ip: IpAddr,
    pub port: u16,
    pub https: bool,
    pub alias: String,
    pub model: String,
    pub version: String,
    pub fingerprint: String,
}

impl Peer {
    pub fn read(ip: IpAddr, info: &Value) -> Option<Self> {
        let text = |key: &str, max| ui::clean_line(ui::text(info, key), max);
        let port = match &info["port"] {
            Value::Null => DISCOVERY_PORT,
            port => u16::try_from(port.as_u64()?).ok().filter(|p| *p > 0)?,
        };
        let peer = Self {
            ip,
            port,
            https: info["protocol"] != "http",
            alias: text("alias", 80),
            model: text("deviceModel", 80),
            version: text("version", 20),
            fingerprint: text("fingerprint", 128),
        };
        (!peer.alias.is_empty() && !peer.fingerprint.is_empty()).then_some(peer)
    }

    fn url(&self, path: &str) -> String {
        let scheme = if self.https { "https" } else { "http" };
        format!("{scheme}://{}{API}{path}", SocketAddr::new(self.ip, self.port))
    }
}

/// LocalSend certificates are self-signed. What proves the identity is that the certificate
/// hash equals the fingerprint the device announced.
#[derive(Debug)]
struct Pinned {
    expected: Option<String>,
    seen: Arc<Mutex<String>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fingerprint = digest(certificate);
        if self.expected.as_ref().is_some_and(|expected| !expected.eq_ignore_ascii_case(&fingerprint)) {
            return Err(rustls::Error::General("fingerprint mismatch".into()));
        }
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = fingerprint;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, certificate, signature, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, certificate, signature, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// The cryptography every other request in this program already uses. Its only shortcoming,
/// which rustls warns about, is that it lacks post-quantum key exchange; LocalSend has none.
#[allow(deprecated)]
pub fn crypto() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// A client for one device, and the certificate hash it will have seen after a request.
fn client(expected: Option<String>) -> Result<(Client, Arc<Mutex<String>>), String> {
    let failed = "The network client could not be started";
    let provider = crypto();
    let seen = Arc::<Mutex<String>>::default();
    let verifier = Pinned { expected, seen: seen.clone(), provider: provider.clone() };
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| failed)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let client = Client::builder()
        .use_preconfigured_tls(tls)
        .redirect(reqwest::redirect::Policy::none())
        // The peer is on the local network, so a web proxy must not see this.
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| failed)?;
    Ok((client, seen))
}

async fn read_json(mut response: Response) -> Result<Value, String> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection to the device was lost")? {
        body.extend_from_slice(&chunk);
        if body.len() > 1024 * 1024 {
            return Err("The device sent an unexpectedly long answer".into());
        }
    }
    serde_json::from_slice(&body).map_err(|_| "The device did not answer like LocalSend".into())
}

/// Asks a device at a known address who it is. Tries HTTPS first, as LocalSend does by default.
pub async fn lookup(ip: IpAddr, port: u16) -> Result<Peer, String> {
    for https in [true, false] {
        let (client, seen) = client(None)?;
        let scheme = if https { "https" } else { "http" };
        let url = format!("{scheme}://{}{API}/info", SocketAddr::new(ip, port));
        let Ok(response) = client.get(url).timeout(Duration::from_secs(4)).send().await else { continue };
        if response.status() != StatusCode::OK {
            continue;
        }
        let info = read_json(response).await?;
        let mut peer = Peer::read(ip, &info).ok_or("The device did not answer like LocalSend")?;
        (peer.port, peer.https) = (port, https);
        if https {
            let seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
            if !peer.fingerprint.eq_ignore_ascii_case(&seen) {
                return Err("The device's certificate does not match its fingerprint, so it was not added".into());
            }
        }
        return Ok(peer);
    }
    Err("No LocalSend device answered at that address".into())
}

/// Where discovery listens and sends. Test builds stay on this computer.
fn discovery_socket(config: &Config) -> Result<(UdpSocket, SocketAddr), String> {
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::AddrInUse => format!("UDP port {DISCOVERY_PORT} is used by another program"),
        _ => format!("The network cannot be searched: {e}"),
    };
    #[cfg(feature = "fixture-network")]
    {
        let _ = config;
        let port = std::env::var("TEZBAR_PORT_FIXTURE_UDP").ok().and_then(|p| p.parse().ok());
        let socket = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).map_err(failed)?;
        socket.set_nonblocking(true).map_err(failed)?;
        let port: u16 = port.ok_or("Discovery is off in this test")?;
        Ok((UdpSocket::from_std(socket).map_err(failed)?, (Ipv4Addr::LOCALHOST, port).into()))
    }
    #[cfg(not(feature = "fixture-network"))]
    {
        use socket2::{Domain, Protocol, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).map_err(failed)?;
        // The LocalSend app listens on the same port.
        socket.set_reuse_address(true).map_err(failed)?;
        #[cfg(unix)]
        socket.set_reuse_port(true).map_err(failed)?;
        socket.set_nonblocking(true).map_err(failed)?;
        socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT)).into()).map_err(failed)?;
        socket.join_multicast_v4(&config.group, &config.interface).map_err(failed)?;
        if !config.interface.is_unspecified() {
            socket.set_multicast_if_v4(&config.interface).map_err(failed)?;
        }
        let socket = UdpSocket::from_std(socket.into()).map_err(failed)?;
        Ok((socket, (config.group, DISCOVERY_PORT).into()))
    }
}

/// Announces this device and passes on every device that answers, until dropped.
async fn announce(config: &Config, identity: &Identity, found: &(dyn Fn(Peer) + Send + Sync)) -> Result<(), String> {
    let (socket, target) = discovery_socket(config)?;
    let mut message = config.info(identity);
    message["announce"] = json!(true);
    let (hello, mut answer) = (message.to_string(), message);
    answer["announce"] = json!(false);
    let answer = answer.to_string();
    let mut again = interval(Duration::from_secs(5));
    let mut buffer = vec![0; 16 * 1024];
    loop {
        tokio::select! {
            _ = again.tick() => {
                socket.send_to(hello.as_bytes(), target).await.map_err(|e| format!("The network cannot be searched: {e}"))?;
            }
            received = socket.recv_from(&mut buffer) => {
                // Windows reports an unreachable earlier target here. That is no reason to stop.
                let Ok((length, from)) = received else {
                    sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let Ok(info) = serde_json::from_slice::<Value>(&buffer[..length]) else { continue };
                let Some(peer) = Peer::read(from.ip(), &info) else { continue };
                if peer.fingerprint.eq_ignore_ascii_case(&identity.fingerprint) {
                    continue;
                }
                if info["announce"] == true || info["announcement"] == true {
                    let _ = socket.send_to(answer.as_bytes(), target).await;
                }
                found(peer);
            }
        }
    }
}

pub async fn discover(config: &Config, identity: &Identity, found: &(dyn Fn(Peer) + Send + Sync)) -> Result<(), String> {
    match timeout(Duration::from_secs(config.seconds), announce(config, identity, found)).await {
        Ok(result) => result,
        Err(_) => Ok(()),
    }
}

/// Keeps the device visible for as long as the receive server runs.
pub async fn stay_visible(config: Config, identity: Identity, found: impl Fn(Peer) + Send + Sync) {
    loop {
        let _ = announce(&config, &identity, &found).await;
        sleep(Duration::from_secs(10)).await;
    }
}

pub struct Outgoing {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub mime: String,
    /// Text messages are shown by the receiver without saving a file.
    pub preview: Option<String>,
}

async fn upload(client: &Client, url: String, file: &Outgoing, sent: &Arc<AtomicU64>) -> Result<(), String> {
    let handle = tokio::fs::File::open(&file.path).await.map_err(|_| format!("{} can no longer be read", file.name))?;
    let counter = sent.clone();
    // Exactly the announced number of bytes, even if the file is growing.
    let body = stream::try_unfold(handle.take(file.size), move |mut reader| {
        let counter = counter.clone();
        async move {
            let mut chunk = vec![0; 64 * 1024];
            let count = reader.read(&mut chunk).await?;
            chunk.truncate(count);
            counter.fetch_add(count as u64, Ordering::Relaxed);
            Ok::<_, std::io::Error>((count > 0).then_some((chunk, reader)))
        }
    });
    let request = client
        .post(url)
        .header("Content-Type", &file.mime)
        .header("Content-Length", file.size)
        .body(reqwest::Body::wrap_stream(body))
        .send();
    let stalled = async {
        let mut last = u64::MAX;
        loop {
            let now = sent.load(Ordering::Relaxed);
            if now == last {
                return;
            }
            last = now;
            sleep(Duration::from_secs(60)).await;
        }
    };
    let response = tokio::select! {
        response = request => response.map_err(|_| format!("The connection was lost while sending {}", file.name))?,
        _ = stalled => return Err("The device stopped accepting data".into()),
    };
    if response.status().is_success() {
        return Ok(());
    }
    Err(format!("The device did not accept {} (HTTP {})", file.name, response.status().as_u16()))
}

/// Tells the receiver that a transfer ended early, also when the user cancels by dropping it.
struct Transfer {
    client: Client,
    url: Option<String>,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        if let (Some(url), Ok(runtime)) = (self.url.take(), tokio::runtime::Handle::try_current()) {
            let request = self.client.post(url).timeout(Duration::from_secs(3)).send();
            runtime.spawn(async move { drop(request.await) });
        }
    }
}

/// Offers the files, waits for the receiver's decision, then uploads what was accepted.
/// Returns how many files arrived.
pub async fn send(
    peer: &Peer,
    info: &Value,
    files: &[Outgoing],
    pin: &str,
    sent: &Arc<AtomicU64>,
) -> Result<usize, String> {
    let (client, _) = client(Some(peer.fingerprint.clone()))?;
    let ids: Vec<String> = files.iter().map(|_| random_id()).collect();
    let offer: Map<String, Value> = ids
        .iter()
        .zip(files)
        .map(|(id, file)| {
            let mut entry = json!({"id": id, "fileName": file.name, "size": file.size, "fileType": file.mime});
            if let Some(preview) = &file.preview {
                entry["preview"] = json!(preview);
            }
            (id.clone(), entry)
        })
        .collect();
    let query = if pin.is_empty() { String::new() } else { format!("?pin={}", sdk::encode_component(pin)) };
    let response = client
        .post(peer.url(&format!("/prepare-upload{query}")))
        .json(&json!({"info": info, "files": offer}))
        // The other person needs time to decide.
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .map_err(|error| match error.is_timeout() && !error.is_connect() {
            true => format!("{} did not answer within two minutes", peer.alias),
            false if peer.https => {
                format!("Could not connect securely to {}. Check that LocalSend is open there, then discover devices again.", peer.alias)
            }
            false => format!("Could not connect to {}. Check that LocalSend is open there.", peer.alias),
        })?;
    match response.status().as_u16() {
        200 => {}
        204 => return Ok(files.len()),
        401 if pin.is_empty() => return Err("The device asks for a PIN. Go back and enter it.".into()),
        401 => return Err("The device did not accept the PIN".into()),
        403 => return Err(format!("{} declined the transfer", peer.alias)),
        409 => return Err(format!("{} is busy with another transfer", peer.alias)),
        429 => return Err("Too many attempts. Wait a moment and try again.".into()),
        status => return Err(format!("The device refused the transfer (HTTP {status})")),
    }
    let answer = read_json(response).await?;
    let session = ui::text(&answer, "sessionId");
    let tokens = answer["files"].as_object().filter(|_| !session.is_empty()).ok_or("The device gave an incomplete answer")?;
    let session = sdk::encode_component(session);
    let mut transfer = Transfer { client: client.clone(), url: Some(peer.url(&format!("/cancel?sessionId={session}"))) };
    let mut count = 0;
    for (id, file) in ids.iter().zip(files) {
        // The receiver may have picked only some of the files.
        let Some(token) = tokens.get(id).and_then(Value::as_str) else { continue };
        let path = format!("/upload?sessionId={session}&fileId={id}&token={}", sdk::encode_component(token));
        upload(&client, peer.url(&path), file, sent).await?;
        count += 1;
    }
    transfer.url = None;
    Ok(count)
}

/// The address other devices would use. Connecting a UDP socket picks a route and sends nothing.
pub fn local_ip() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    socket.local_addr().ok().map(|address| address.ip()).filter(|ip| !ip.is_unspecified())
}

/// `192.168.1.20` or `192.168.1.20:53317`.
pub fn parse_address(raw: &str) -> Result<(IpAddr, u16), String> {
    let raw = raw.trim();
    if let Ok(address) = raw.parse::<SocketAddr>() {
        return Ok((address.ip(), address.port()));
    }
    raw.parse().map(|ip| (ip, DISCOVERY_PORT)).map_err(|_| "Enter an IP address, for example 192.168.1.20".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_are_read_defensively() {
        let ip = IpAddr::from([127, 0, 0, 1]);
        let info = json!({"alias": "Телефон 📱\n", "deviceModel": null, "fingerprint": "AB", "port": 53317, "protocol": "http"});
        let peer = Peer::read(ip, &info).unwrap();
        assert_eq!((peer.alias.as_str(), peer.https, peer.url("/info")), ("Телефон 📱", false, "http://127.0.0.1:53317/api/localsend/v2/info".into()));
        let missing_protocol = Peer::read(ip, &json!({"alias": "x", "fingerprint": "y"})).unwrap();
        assert!(missing_protocol.https && missing_protocol.port == 53317);
        for bad in [
            json!(null),
            json!([]),
            json!({"alias": "x"}),
            json!({"alias": "", "fingerprint": "y"}),
            json!({"alias": "x", "fingerprint": "y", "port": 70000}),
            json!({"alias": "x", "fingerprint": "y", "port": "80"}),
        ] {
            assert_eq!(Peer::read(ip, &bad), None, "{bad}");
        }
        let long = Peer::read(ip, &json!({"alias": "я".repeat(9999), "fingerprint": "y"})).unwrap();
        assert!(long.alias.len() <= 80);
    }

    #[test]
    fn preferences_are_checked() {
        let good = Config::read(&json!({})).unwrap();
        assert_eq!((good.port, good.quick_save.as_str(), good.announce, good.receive), (53318, "off", true, false));
        for (preferences, message) in [
            (json!({"httpPort": "80"}), "port"),
            (json!({"httpPort": "x"}), "port"),
            (json!({"multicastAddress": "8.8.8.8"}), "multicast"),
            (json!({"networkInterface": "eth0"}), "IPv4"),
            (json!({"downloadPath": "files"}), "full path"),
        ] {
            assert!(Config::read(&preferences).err().unwrap().contains(message), "{preferences}");
        }
    }

    #[test]
    fn addresses_need_no_port() {
        assert_eq!(parse_address(" 10.0.0.7 ").unwrap(), ([10, 0, 0, 7].into(), 53317));
        assert_eq!(parse_address("10.0.0.7:1234").unwrap().1, 1234);
        assert_eq!(parse_address("[::1]:9").unwrap().1, 9);
        assert!(parse_address("example.com").is_err() && parse_address("").is_err());
    }

    #[test]
    fn identities_and_ids_are_unique() {
        let (one, two) = (Identity::create().unwrap(), Identity::create().unwrap());
        assert_eq!(one.fingerprint.len(), 64);
        assert_ne!(one.fingerprint, two.fingerprint);
        assert!(random_id().len() == 32 && random_id() != random_id());
    }
}
