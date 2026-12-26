//! A connection to an Apple TV over Apple's Companion protocol, the one the remote in Control
//! Center speaks. A frame is a kind, a length and a message; after both sides proved who they are,
//! every message is encrypted.
use super::{
    keys::{self, Cipher, Pairing, Setup, Verified, Verify},
    mdns::Device,
    opack::Op,
    plist::{self, Archive, Node},
};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex as Lock, PoisonError,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{tcp::{OwnedReadHalf, OwnedWriteHalf}, TcpStream},
    sync::{broadcast, oneshot, Mutex},
    task::JoinHandle,
    time::{sleep, timeout},
};

/// Kinds of frames: the first step and the later steps of pairing and of proving, then messages.
const PAIR: u8 = 3;
const PAIR_NEXT: u8 = 4;
const PROVE: u8 = 5;
const PROVE_NEXT: u8 = 6;
const MESSAGE: u8 = 8;
const LARGEST: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum Trouble {
    /// No connection, no answer, or the connection ended.
    Silent,
    /// The Apple TV does not accept our keys or the PIN. The number is its reason.
    Rejected(u8),
    /// The Apple TV understood and said no.
    Refused(String),
    Other(String),
}

impl From<String> for Trouble {
    fn from(error: String) -> Self {
        Trouble::Other(error)
    }
}

/// The Apple TV needs time between steps; a test does not.
pub fn pace(milliseconds: u64) -> Duration {
    Duration::from_millis(if cfg!(feature = "fixture-network") { milliseconds / 20 } else { milliseconds })
}

pub async fn wait(milliseconds: u64) {
    sleep(pace(milliseconds)).await;
}

/// How long one answer may take.
fn patience() -> Duration {
    if cfg!(feature = "fixture-network") { Duration::from_millis(1500) } else { Duration::from_secs(5) }
}

fn header(kind: u8, length: usize) -> Result<[u8; 4], Trouble> {
    let size = u32::try_from(length).ok().filter(|_| length <= LARGEST).ok_or_else(|| Trouble::Other("That is too much text for the Apple TV".into()))?;
    let [_, a, b, c] = size.to_be_bytes();
    Ok([kind, a, b, c])
}

async fn frame(from: &mut (impl AsyncRead + Unpin)) -> std::io::Result<([u8; 4], Vec<u8>)> {
    let mut head = [0; 4];
    from.read_exact(&mut head).await?;
    let length = usize::try_from(u32::from_be_bytes([0, head[1], head[2], head[3]])).unwrap_or(usize::MAX);
    if length > LARGEST {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; length];
    from.read_exact(&mut data).await?;
    Ok((head, data))
}

/// A connection before there are keys for it.
struct Wire(TcpStream);

impl Wire {
    async fn open(device: &Device) -> Result<Self, Trouble> {
        let connect = TcpStream::connect((device.address.as_str(), device.port));
        let stream = timeout(Duration::from_secs(3), connect).await.map_err(|_| Trouble::Silent)?.map_err(|_| Trouble::Silent)?;
        let _ = stream.set_nodelay(true);
        Ok(Self(stream))
    }

    /// Sends one step and waits for its answer: the tagged values in it.
    async fn step(&mut self, kind: u8, data: &[(u8, &[u8])], extra: Option<(&str, u64)>) -> Result<Vec<u8>, Trouble> {
        let mut entries = vec![("_pd".to_owned(), Op::Bytes(keys::write(data)))];
        entries.extend(extra.map(|(name, value)| (name.to_owned(), value.into())));
        let body = Op::Map(entries).encode();
        let whole = [&header(kind, body.len())?[..], &body].concat();
        let wanted = match kind {
            PAIR => PAIR_NEXT,
            PROVE => PROVE_NEXT,
            kind => kind,
        };
        let talk = async {
            self.0.write_all(&whole).await?;
            loop {
                let (head, data) = frame(&mut self.0).await?;
                if head[0] == wanted && !data.is_empty() {
                    return Ok::<_, std::io::Error>(data);
                }
            }
        };
        let answer = timeout(patience(), talk).await.map_err(|_| Trouble::Silent)?.map_err(|_| Trouble::Silent)?;
        let values = Op::decode(&answer)?.get("_pd").bytes().map(<[u8]>::to_vec).unwrap_or_default();
        match keys::read(&values, keys::ERROR) {
            Some(reason) => Err(Trouble::Rejected(reason.first().copied().unwrap_or(0))),
            None => Ok(values),
        }
    }
}

fn value(values: &[u8], tag: u8) -> Result<Vec<u8>, Trouble> {
    keys::read(values, tag).ok_or_else(|| Trouble::Other("The Apple TV left something out of its answer".into()))
}

/// The Apple TV shows a PIN and waits for it.
pub struct Invitation {
    wire: Wire,
    salt: Vec<u8>,
    public: Vec<u8>,
}

impl Invitation {
    pub async fn ask(device: &Device) -> Result<Self, Trouble> {
        let mut wire = Wire::open(device).await?;
        let values = wire.step(PAIR, &[(keys::METHOD, &[0]), (keys::STEP, &[1])], Some(("_pwTy", 1))).await?;
        Ok(Self { salt: value(&values, keys::SALT)?, public: value(&values, keys::PUBLIC)?, wire })
    }

    pub async fn accept(self, pin: &str) -> Result<Pairing, Trouble> {
        let Self { mut wire, salt, public } = self;
        let pin = pin.to_owned();
        // Numbers with thousands of bits take a moment.
        let setup = tokio::task::spawn_blocking(move || Setup::prove(&pin, &salt, &public)).await.map_err(|_| Trouble::Other("Pairing was interrupted".into()))??;
        wire.step(PAIR_NEXT, &[(keys::STEP, &[3]), (keys::PUBLIC, &setup.public), (keys::PROOF, &setup.proof)], Some(("_pwTy", 1))).await?;
        let values = wire.step(PAIR_NEXT, &[(keys::STEP, &[5]), (keys::SEALED, &setup.introduction)], Some(("_pwTy", 1))).await?;
        Ok(setup.finish(&value(&values, keys::SEALED)?)?)
    }
}

struct Outgoing {
    stream: OwnedWriteHalf,
    key: Cipher,
    count: u64,
}

struct Shared {
    out: Mutex<Outgoing>,
    waiting: Lock<HashMap<u64, oneshot::Sender<Op>>>,
    events: broadcast::Sender<(String, Op)>,
    next: AtomicU64,
    lost: AtomicBool,
}

impl Shared {
    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<Op>>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn listen(self: Arc<Self>, mut stream: OwnedReadHalf, key: Cipher) {
        let mut count = 0;
        while let Ok((head, data)) = frame(&mut stream).await {
            if data.is_empty() {
                continue;
            }
            // Once a message cannot be read, none after it can.
            let Some(plain) = key.open(keys::count(count), &head, &data) else { break };
            count += 1;
            let Some(message) = (7..=9).contains(&head[0]).then(|| Op::decode(&plain).ok()).flatten() else { continue };
            match message.get("_t").int() {
                Some(1) => {
                    let name = message.get("_i").text().unwrap_or_default().to_owned();
                    let _ = self.events.send((name, message.get("_c").clone()));
                }
                Some(3) => {
                    let waiting = message.get("_x").int().and_then(|number| self.waiting().remove(&number));
                    if let Some(waiting) = waiting {
                        let _ = waiting.send(message);
                    }
                }
                _ => {}
            }
        }
        self.lost.store(true, Ordering::Relaxed);
        // Nobody waits for an answer that cannot come.
        self.waiting().clear();
    }
}

/// A connection with keys. It closes when this is dropped.
pub struct Link {
    shared: Arc<Shared>,
    reader: JoinHandle<()>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl Link {
    pub async fn open(device: &Device, pairing: &Pairing) -> Result<Self, Trouble> {
        let mut wire = Wire::open(device).await?;
        let verify = Verify::new()?;
        let values = wire.step(PROVE, &[(keys::STEP, &[1]), (keys::PUBLIC, &verify.public)], Some(("_auTy", 4))).await?;
        let (public, sealed) = (value(&values, keys::PUBLIC)?, value(&values, keys::SEALED)?);
        let Verified { message, outgoing, incoming } = verify.answer(pairing, &public, &sealed).ok_or(Trouble::Rejected(0))?;
        wire.step(PROVE_NEXT, &[(keys::STEP, &[3]), (keys::SEALED, &message)], None).await?;

        let (read, write) = wire.0.into_split();
        let [low, high] = keys::random::<2>()?;
        let shared = Arc::new(Shared {
            out: Mutex::new(Outgoing { stream: write, key: outgoing, count: 0 }),
            waiting: Lock::default(),
            events: broadcast::channel(256).0,
            next: AtomicU64::new(u16::from_le_bytes([low, high]).into()),
            lost: AtomicBool::new(false),
        });
        let reader = tokio::spawn(shared.clone().listen(read, incoming));
        let link = Self { shared, reader };
        link.introduce(&pairing.client).await?;
        Ok(link)
    }

    async fn introduce(&self, client: &[u8]) -> Result<(), Trouble> {
        let id: String = crate::kit::hex(client).chars().take(12).collect();
        let about = |id: Op| {
            Op::map([
                ("_bf", 0.into()), ("_cf", 512.into()), ("_clFl", 128.into()), ("_i", id), ("_idsID", client.to_vec().into()), ("_pubID", "FF:70:79:61:74:76".into()),
                ("_sf", 256.into()), ("_sv", "170.18".into()), ("model", "iPhone10,6".into()), ("name", "Tezbar".into()),
            ])
        };
        let session = u32::from_le_bytes(keys::random()?);
        self.exchange("_systemInfo", about(Op::Null)).await?;
        self.exchange("_touchStart", Op::map([("_height", 1000.0.into()), ("_tFl", 0.into()), ("_width", 1000.0.into())])).await?;
        self.exchange("_sessionStart", Op::map([("_srvT", "com.apple.tvremoteservices".into()), ("_sid", u64::from(session).into())])).await?;
        self.exchange("_tiStart", Op::map([])).await?;
        self.interest("_iMC").await?;
        // An Apple TV tells what it plays only to a client with an id.
        self.exchange("_systemInfo", about(id.as_str().into())).await?;
        Ok(())
    }

    pub fn alive(&self) -> bool {
        !self.shared.lost.load(Ordering::Relaxed)
    }

    async fn send(&self, name: &str, kind: u64, content: Op, number: u64) -> Result<(), Trouble> {
        let plain = Op::map([("_i", name.into()), ("_t", kind.into()), ("_c", content), ("_x", number.into())]).encode();
        // The signature of a message adds 16 bytes, and the header is signed with that length.
        let head = header(MESSAGE, plain.len() + 16)?;
        let mut out = self.shared.out.lock().await;
        let sealed = out.key.seal(keys::count(out.count), &head, &plain)?;
        out.count += 1;
        let whole = [&head[..], &sealed].concat();
        let sent = timeout(patience(), out.stream.write_all(&whole)).await;
        if !matches!(sent, Ok(Ok(()))) {
            // Half a message may be on its way, so nothing else can follow.
            self.shared.lost.store(true, Ordering::Relaxed);
            return Err(Trouble::Silent);
        }
        Ok(())
    }

    pub async fn event(&self, name: &str, content: Op) -> Result<(), Trouble> {
        let number = self.shared.next.fetch_add(1, Ordering::Relaxed);
        self.send(name, 1, content, number).await
    }

    async fn exchange(&self, name: &str, content: Op) -> Result<Op, Trouble> {
        if !self.alive() {
            return Err(Trouble::Silent);
        }
        let number = self.shared.next.fetch_add(1, Ordering::Relaxed);
        let (send, receive) = oneshot::channel();
        self.shared.waiting().insert(number, send);
        let answer = async {
            self.send(name, 2, content, number).await?;
            timeout(patience(), receive).await.map_err(|_| Trouble::Silent)?.map_err(|_| Trouble::Silent)
        };
        let answer = answer.await;
        self.shared.waiting().remove(&number);
        answer
    }

    /// A request whose refusal is an error. The Apple TV says no with an error in the answer.
    pub async fn request(&self, name: &str, content: Op) -> Result<Op, Trouble> {
        let answer = self.exchange(name, content).await?;
        let nested = answer.get("_eu");
        let pick = |key| if nested.get(key) == &Op::Null { answer.get(key) } else { nested.get(key) };
        let (code, domain) = (pick("_ec").int().filter(|code| *code != 0), pick("_ed").text().filter(|domain| !domain.is_empty()));
        if code.is_none() && domain.is_none() {
            return Ok(answer);
        }
        let parts = [domain.map(str::to_owned), code.map(|code| format!("code {code}"))];
        Err(Trouble::Refused(format!("{name} ({})", parts.into_iter().flatten().collect::<Vec<_>>().join(", "))))
    }

    pub async fn interest(&self, event: &str) -> Result<(), Trouble> {
        self.event("_interest", Op::map([("_regEvents", Op::List(vec![event.into()]))])).await
    }

    pub fn events(&self) -> broadcast::Receiver<(String, Op)> {
        self.shared.events.subscribe()
    }

    /// Presses a button and lets it go after `hold` milliseconds.
    pub async fn press(&self, button: u64, hold: u64) -> Result<(), Trouble> {
        let state = |down: u64| Op::map([("_hBtS", down.into()), ("_hidC", button.into())]);
        self.request("_hidC", state(1)).await?;
        if hold > 0 {
            wait(hold).await;
        }
        self.request("_hidC", state(2)).await?;
        Ok(())
    }

    /// 1 play, 2 pause, 3 next, 4 previous.
    pub async fn media(&self, command: u64) -> Result<(), Trouble> {
        self.request("_mcc", Op::map([("_mcc", command.into())])).await.map(|_| ())
    }

    /// Moves within what is playing. A negative number goes back.
    pub async fn skip(&self, seconds: f64) -> Result<(), Trouble> {
        self.request("_mcc", Op::map([("_mcc", 7.into()), ("_skpS", seconds.into())])).await.map(|_| ())
    }

    /// Opens an app by its bundle id, or an address in the app it belongs to.
    pub async fn launch(&self, target: &str) -> Result<(), Trouble> {
        let kind = if target.contains("://") { "_urlS" } else { "_bundleID" };
        self.request("_launchApp", Op::map([(kind, target.into())])).await.map(|_| ())
    }

    /// The installed apps: bundle id and name.
    pub async fn apps(&self) -> Result<Vec<(String, String)>, Trouble> {
        // Newer versions of tvOS answer only within such a session.
        self.request("TVRCSessionStart", Op::map([("ProtocolVersionKey", "1.2".into())])).await?;
        let answer = self.request("FetchLaunchableApplicationsEvent", Op::map([])).await?;
        Ok(answer.get("_c").entries().iter().filter_map(|(id, name)| Some((id.clone(), name.text()?.to_owned()))).collect())
    }

    /// The text field that has the focus on the television: its session and the text in it.
    async fn field(&self) -> Result<Option<(Vec<u8>, String)>, Trouble> {
        // Starting again brings the present state.
        self.exchange("_tiStop", Op::map([])).await?;
        let answer = self.exchange("_tiStart", Op::map([])).await?;
        let Some(data) = answer.get("_c").get("_tiD").bytes() else { return Ok(None) };
        let archive = Archive::open(data);
        let session = archive.as_ref().and_then(|archive| [&["sessionUUID"][..], &["sessionUUID", "NS.uuidbytes"]].iter().find_map(|path| match archive.find(path) {
            Some(Node::Data(session)) => Some(session),
            _ => None,
        }));
        let text = archive.and_then(|archive| archive.text(&["documentState", "docSt", "contextBeforeInput"])).unwrap_or_default();
        Ok(Some((session.unwrap_or_default(), text)))
    }

    pub async fn focused(&self) -> bool {
        matches!(self.field().await, Ok(Some(_)))
    }

    pub async fn typed(&self) -> Result<Option<String>, Trouble> {
        Ok(self.field().await?.map(|(_, text)| text))
    }

    /// Replaces the text of the field. False when no field has the focus.
    pub async fn enter(&self, text: &str) -> Result<bool, Trouble> {
        let Some((session, _)) = self.field().await?.filter(|(session, _)| !session.is_empty()) else { return Ok(false) };
        let edit = |add| Op::map([("_tiV", 1.into()), ("_tiD", plist::edit(&session, add).into())]);
        self.event("_tiC", edit(None)).await?;
        if !text.is_empty() {
            self.event("_tiC", edit(Some(text))).await?;
        }
        Ok(true)
    }
}
