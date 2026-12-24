//! LocalSend protocol v2, the receiving half.
//!
//! Nothing is written before the user, or their Quick Save setting, accepts a transfer. After
//! that only the announced files are taken, from the same address, up to the announced sizes.
use super::{
    hub::{hub, Hub},
    net::{self, random_id, Config, Identity, Peer, API},
};
use crate::shared;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    body::{Bytes, Incoming as Body},
    service::service_fn,
    Method, Request, Response,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    convert::Infallible,
    net::{IpAddr, Ipv4Addr},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use tezbar_port_kit::ui;
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    sync::{oneshot, watch},
    task::JoinSet,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;
use url::form_urlencoded;

const MAX_FILES: usize = 500;
/// 20 GB for one transfer.
const MAX_BYTES: u64 = 20_000_000_000;
const MAX_CONNECTIONS: usize = 64;
const DECISION: Duration = Duration::from_secs(300);
const IDLE: Duration = Duration::from_secs(300);

/// A transfer that waits for the user.
pub struct Pending {
    pub alias: String,
    pub ip: IpAddr,
    pub files: Vec<(String, u64)>,
    pub at: SystemTime,
    pub decide: Option<oneshot::Sender<bool>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Expected,
    Arriving,
    Saved,
}

struct Slot {
    token: String,
    name: String,
    size: u64,
    sha256: String,
    stage: Stage,
}

/// An accepted transfer.
pub struct Incoming {
    pub alias: String,
    ip: IpAddr,
    slots: HashMap<String, Slot>,
    pub received: u64,
    pub total: u64,
    active: Instant,
    stop: watch::Sender<bool>,
}

impl Incoming {
    pub fn count(&self) -> (usize, usize) {
        (self.slots.values().filter(|s| s.stage == Stage::Saved).count(), self.slots.len())
    }

    fn idle(&self) -> bool {
        self.active.elapsed() > IDLE && !self.slots.values().any(|s| s.stage == Stage::Arriving)
    }
}

type Reply = Response<Full<Bytes>>;

fn reply(status: u16, body: Value) -> Reply {
    let text = if body.is_null() { String::new() } else { body.to_string() };
    let mut reply = Response::new(Full::new(Bytes::from(text)));
    *reply.status_mut() = hyper::StatusCode::from_u16(status).unwrap_or(hyper::StatusCode::INTERNAL_SERVER_ERROR);
    reply.headers_mut().insert("Content-Type", hyper::header::HeaderValue::from_static("application/json"));
    reply
}

fn refuse(status: u16, message: &str) -> Reply {
    reply(status, json!({"message": message}))
}

/// The status and reason to refuse a request with.
type Refusal = (u16, &'static str);

fn offered(files: &Value) -> Result<HashMap<String, Slot>, Refusal> {
    let files = files.as_object().filter(|f| !f.is_empty()).ok_or((400, "No files"))?;
    if files.len() > MAX_FILES {
        return Err((413, "Too many files"));
    }
    let mut total = 0_u64;
    let mut slots = HashMap::new();
    for (id, file) in files {
        let size = file["size"].as_u64().ok_or((400, "Invalid file size"))?;
        let name = file["fileName"].as_str().ok_or((400, "Invalid file name"))?;
        total = total.saturating_add(size);
        if total > MAX_BYTES {
            return Err((413, "The transfer is too large"));
        }
        if id.is_empty() || id.len() > 200 {
            return Err((400, "Invalid file id"));
        }
        slots.insert(
            id.clone(),
            Slot {
                token: random_id(),
                name: shared::safe_file_name(name),
                size,
                sha256: ui::text(file, "sha256").to_owned(),
                stage: Stage::Expected,
            },
        );
    }
    if slots.values().any(|slot| slot.token.is_empty()) {
        return Err((500, "No randomness available"));
    }
    Ok(slots)
}

/// Removes the question from the screen when it is answered, expires or the sender hangs up.
struct Question(String);

impl Drop for Question {
    fn drop(&mut self) {
        hub().pending.remove(&self.0);
        Hub::changed();
    }
}

async fn ask(alias: &str, ip: IpAddr, slots: &HashMap<String, Slot>) -> Result<bool, Refusal> {
    let id = random_id();
    let (decide, decision) = oneshot::channel();
    {
        let mut hub = hub();
        let theirs = hub.pending.values().filter(|p| p.ip == ip).count();
        if theirs >= 2 || hub.pending.len() >= 8 || id.is_empty() {
            return Err((429, "Too many requests"));
        }
        let mut files: Vec<_> = slots.values().map(|s| (s.name.clone(), s.size)).collect();
        files.sort();
        let entry = Pending { alias: alias.into(), ip, files, at: SystemTime::now(), decide: Some(decide) };
        hub.pending.insert(id.clone(), entry);
    }
    let _question = Question(id);
    Hub::changed();
    Hub::notify("LocalSend", &format!("{alias} wants to send {}", shared::plural(slots.len(), "file")));
    Ok(matches!(timeout(DECISION, decision).await, Ok(Ok(true))))
}

async fn body(request: Request<Body>) -> Option<Value> {
    let read = Limited::new(request.into_body(), 4 * 1024 * 1024).collect();
    let bytes = timeout(Duration::from_secs(30), read).await.ok()?.ok()?.to_bytes();
    serde_json::from_slice(&bytes).ok()
}

async fn prepare(request: Request<Body>, ip: IpAddr) -> Reply {
    let Some(offer) = body(request).await else {
        return refuse(400, "Invalid body");
    };
    let slots = match offered(&offer["files"]) {
        Ok(slots) => slots,
        Err((status, message)) => return refuse(status, message),
    };
    let alias = ui::clean_line(ui::text(&offer["info"], "alias"), 80);
    let alias = if alias.is_empty() { "Unknown device".to_owned() } else { alias };
    let fingerprint = ui::text(&offer["info"], "fingerprint").to_owned();
    let (mode, favorite) = {
        let hub = hub();
        // Anyone on the network can repeat a fingerprint they overheard, so a favourite is
        // only let in unasked from the address it is known at.
        let favorite = hub.favorites.iter().find(|p| p.fingerprint.eq_ignore_ascii_case(&fingerprint)).map(|p| p.ip == ip);
        (hub.quick_save(), favorite)
    };
    let accepted = match (mode.as_str(), favorite) {
        ("on", _) | ("favorites", Some(true)) => Ok(true),
        ("favorites", None) => return refuse(403, "Only favorites can send files"),
        _ => ask(&alias, ip, &slots).await,
    };
    match accepted {
        Ok(true) => {}
        Ok(false) => return refuse(403, "Rejected"),
        Err((status, message)) => return refuse(status, message),
    }
    let session = random_id();
    let tokens: Map<String, Value> = slots.iter().map(|(id, slot)| (id.clone(), json!(slot.token))).collect();
    let total = slots.values().map(|slot| slot.size).sum();
    {
        let mut hub = hub();
        hub.incoming.retain(|_, transfer| !transfer.idle());
        if hub.incoming.len() >= 8 || session.is_empty() {
            return refuse(409, "Busy with other transfers");
        }
        let stop = watch::channel(false).0;
        hub.incoming.insert(session.clone(), Incoming { alias, ip, slots, received: 0, total, active: Instant::now(), stop });
    }
    Hub::changed();
    reply(200, json!({"sessionId": session, "files": tokens}))
}

/// Marks a file as arriving, and as expected again unless it was saved.
struct Arrival {
    session: String,
    file: String,
    name: String,
    size: u64,
    sha256: String,
    received: u64,
    saved: bool,
}

impl Arrival {
    fn begin(session: &str, file: &str, token: &str, ip: IpAddr) -> Result<(Self, watch::Receiver<bool>), Refusal> {
        let mut hub = hub();
        let transfer = hub.incoming.get_mut(session).ok_or((404, "Unknown session"))?;
        let slot = transfer.slots.get_mut(file).filter(|slot| slot.token == token && transfer.ip == ip);
        let slot = slot.ok_or((403, "Invalid token or address"))?;
        if slot.stage != Stage::Expected {
            return Err((409, "This file was already sent"));
        }
        slot.stage = Stage::Arriving;
        let arrival = Self {
            session: session.into(),
            file: file.into(),
            name: slot.name.clone(),
            size: slot.size,
            sha256: slot.sha256.clone(),
            received: 0,
            saved: false,
        };
        Ok((arrival, transfer.stop.subscribe()))
    }

    fn add(&mut self, bytes: u64) {
        self.received += bytes;
        if let Some(transfer) = hub().incoming.get_mut(&self.session) {
            transfer.received += bytes;
            transfer.active = Instant::now();
        }
        Hub::progress();
    }
}

impl Drop for Arrival {
    fn drop(&mut self) {
        let mut done = None;
        {
            let mut hub = hub();
            if let Some(transfer) = hub.incoming.get_mut(&self.session) {
                if let Some(slot) = transfer.slots.get_mut(&self.file) {
                    slot.stage = if self.saved { Stage::Saved } else { Stage::Expected };
                }
                if !self.saved {
                    transfer.received = transfer.received.saturating_sub(self.received);
                }
                let (saved, all) = transfer.count();
                if saved == all {
                    done = Some((transfer.alias.clone(), all));
                    hub.incoming.remove(&self.session);
                }
            }
        }
        Hub::changed();
        if let Some((alias, count)) = done {
            Hub::notify("Files received", &format!("{} from {alias}", shared::plural(count, "file")));
        }
    }
}

async fn save(arrival: &mut Arrival, mut body: Body, folder: PathBuf) -> Result<PathBuf, (u16, String)> {
    let failed = |message: String| (500, message);
    let temp = shared::blocking({
        let folder = folder.clone();
        move || {
            std::fs::create_dir_all(&folder).map_err(|e| format!("The download folder cannot be used: {e}"))?;
            let temp = tempfile::Builder::new().prefix(".localsend-").suffix(".part").tempfile_in(folder);
            temp.map_err(|e| format!("The download folder cannot be written to: {e}"))
        }
    })
    .await
    .map_err(failed)?;
    let (file, temp) = temp.into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    loop {
        let frame = timeout(Duration::from_secs(60), body.frame()).await.map_err(|_| (408, "The sender stopped".into()))?;
        let Some(frame) = frame else { break };
        let frame = frame.map_err(|_| (400, "The connection was lost".to_owned()))?;
        let Ok(data) = frame.into_data() else { continue };
        if arrival.received + data.len() as u64 > arrival.size {
            return Err((413, "The file is larger than announced".into()));
        }
        hash.update(&data);
        file.write_all(&data).await.map_err(|e| failed(format!("The file could not be saved: {e}")))?;
        arrival.add(data.len() as u64);
    }
    if arrival.received != arrival.size {
        return Err((400, "The file is shorter than announced".into()));
    }
    if !arrival.sha256.is_empty() && !net::hex(hash.finish().as_ref()).eq_ignore_ascii_case(&arrival.sha256) {
        return Err((400, "The file arrived damaged".into()));
    }
    file.sync_all().await.map_err(|e| failed(format!("The file could not be saved: {e}")))?;
    drop(file.into_std().await);
    let name = arrival.name.clone();
    shared::blocking(move || shared::place(temp, &folder, &name)).await.map_err(failed)
}

async fn receive(request: Request<Body>, ip: IpAddr) -> Reply {
    let query: HashMap<String, String> =
        form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes()).into_owned().collect();
    let (Some(session), Some(file), Some(token)) = (query.get("sessionId"), query.get("fileId"), query.get("token")) else {
        return refuse(400, "Missing parameters");
    };
    let (mut arrival, mut stop) = match Arrival::begin(session, file, token, ip) {
        Ok(begun) => begun,
        Err((status, message)) => return refuse(status, message),
    };
    let Some(folder) = hub().folder() else {
        return refuse(500, "No download folder");
    };
    let size = arrival.size;
    let saved = tokio::select! {
        biased;
        // Also ends when the transfer itself is removed.
        _ = stop.wait_for(|stop| *stop) => Err((403, "The transfer was cancelled".into())),
        saved = save(&mut arrival, request.into_body(), folder) => saved,
    };
    match saved {
        Ok(path) => {
            arrival.saved = true;
            Hub::remember(&path, size).await;
            reply(200, Value::Null)
        }
        Err((status, message)) => {
            Hub::failed(&format!("{}: {message}", arrival.name));
            // The reason may name a local folder, so the sender only gets the status.
            refuse(status, "The file was not saved")
        }
    }
}

fn cancel(request: &Request<Body>, ip: IpAddr) -> Reply {
    let query = request.uri().query().unwrap_or_default().as_bytes();
    let session = form_urlencoded::parse(query).find(|(key, _)| key == "sessionId").map(|(_, value)| value.into_owned());
    if let Some(session) = session {
        let mut hub = hub();
        if hub.incoming.get(&session).is_some_and(|transfer| transfer.ip == ip) {
            stop_transfer(&mut hub, &session);
        }
    }
    Hub::changed();
    reply(200, Value::Null)
}

pub fn stop_transfer(hub: &mut Hub, session: &str) {
    if let Some(transfer) = hub.incoming.remove(session) {
        transfer.stop.send_replace(true);
    }
}

async fn answer(request: Request<Body>, ip: IpAddr, info: Arc<Value>) -> Result<Reply, Infallible> {
    let path = request.uri().path().strip_prefix(API).unwrap_or_default().to_owned();
    Ok(match (request.method(), path.as_str()) {
        (&Method::GET, "/info") => reply(200, (*info).clone()),
        (&Method::POST, "/register") => {
            if let Some(peer) = body(request).await.and_then(|info| Peer::read(ip, &info)) {
                Hub::found(peer);
            }
            reply(200, (*info).clone())
        }
        (&Method::POST, "/prepare-upload") => prepare(request, ip).await,
        (&Method::POST, "/upload") => receive(request, ip).await,
        (&Method::POST, "/cancel") => cancel(&request, ip),
        _ => refuse(404, "Not found"),
    })
}

async fn connection(stream: impl AsyncRead + AsyncWrite + Unpin, ip: IpAddr, info: Arc<Value>) {
    let service = service_fn(move |request| answer(request, ip, info.clone()));
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(20))
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

fn encryption(identity: &Identity) -> Result<TlsAcceptor, String> {
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(identity.key.clone()).into();
    let config = rustls::ServerConfig::builder_with_provider(net::crypto())
        .with_safe_default_protocol_versions()
        .map_err(|_| "Encryption is not available")?
        .with_no_client_auth()
        .with_single_cert(vec![identity.certificate.clone().into()], key)
        .map_err(|_| "The certificate of this device is damaged")?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// Opens the port and returns the work of serving it. The caller owns that future; dropping
/// it closes every connection.
pub async fn start(config: &Config, identity: &Identity) -> Result<impl std::future::Future<Output = ()> + Send + 'static, String> {
    // Test builds are never reachable from the network.
    let address = if cfg!(feature = "fixture-network") { Ipv4Addr::LOCALHOST } else { config.interface };
    let listener = TcpListener::bind((address, config.port)).await.map_err(|e| match e.kind() {
        std::io::ErrorKind::AddrInUse => format!("Port {} is used by another program. Choose another HTTP port in the settings.", config.port),
        _ => format!("Port {} could not be opened: {e}", config.port),
    })?;
    let acceptor = if config.https { Some(encryption(identity)?) } else { None };
    let mut info = config.info(identity);
    info["port"] = json!(config.port);
    let info = Arc::new(info);
    let (config, identity) = (config.clone(), identity.clone());
    let accept = async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                Some(_) = connections.join_next(), if !connections.is_empty() => {}
                accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                    let Ok((stream, from)) = accepted else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    let (acceptor, info, ip) = (acceptor.clone(), info.clone(), from.ip().to_canonical());
                    connections.spawn(async move {
                        match acceptor {
                            None => connection(stream, ip, info).await,
                            Some(acceptor) => {
                                let handshake = timeout(Duration::from_secs(10), acceptor.accept(stream)).await;
                                if let Ok(Ok(stream)) = handshake {
                                    connection(stream, ip, info).await;
                                }
                            }
                        }
                    });
                }
            }
        }
    };
    Ok(async move {
        let visible = async {
            if config.announce {
                net::stay_visible(config, identity, Hub::found).await;
            } else {
                std::future::pending().await
            }
        };
        tokio::join!(accept, visible);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_are_limited_and_names_are_cleaned() {
        let file = |name: &str, size: Value| json!({"fileName": name, "size": size});
        let slots = offered(&json!({"a": file("../../evil.exe", json!(5)), "b": file("отчёт 📄.pdf", json!(0))})).ok().unwrap();
        assert_eq!((slots["a"].name.as_str(), slots["a"].size), ("evil.exe", 5));
        assert_eq!(slots["b"].name, "отчёт 📄.pdf");
        assert_ne!(slots["a"].token, slots["b"].token);
        let many: Map<String, Value> = (0..=MAX_FILES).map(|i| (i.to_string(), file("x", json!(1)))).collect();
        for (files, status) in [
            (json!(null), 400),
            (json!({}), 400),
            (json!([1]), 400),
            (json!({"a": file("x", json!(-1))}), 400),
            (json!({"a": file("x", json!("5"))}), 400),
            (json!({"a": {"size": 1}}), 400),
            (json!({"": file("x", json!(1))}), 400),
            (json!({"a": file("x", json!(u64::MAX)), "b": file("y", json!(u64::MAX))}), 413),
            (Value::Object(many), 413),
        ] {
            assert_eq!(offered(&files).err().map(|e| e.0), Some(status));
        }
    }
}
