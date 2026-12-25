//! The connection to Telegram as the user's own account, over MTProto.
//!
//! The `grammers` crates do the encryption, framing and TL types. This file keeps the session
//! (server addresses and access keys, encrypted), repeats what may be repeated and turns failures
//! into sentences.
use crate::{kit::{array, text, Fault}, secrets};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use grammers_mtsender::InvocationError;
use grammers_session::{storages::MemorySession, types::DcOption, Session, SessionData};
use grammers_tl_types::{self as tl, Deserializable, RemoteCall};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{sync::{Arc, OnceLock}, time::Duration};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;
use tokio::sync::{mpsc, Mutex};

pub const APPS_PAGE: &str = "https://my.telegram.org/apps";
/// A finished sign-in, and one that still waits for the account's second password.
pub const SESSION: &str = "session";
pub const PENDING: &str = "pending";

/// The connections outlive a single command window, so they belong to the whole extension.
static ROOT: OnceLock<ExtensionContext> = OnceLock::new();
static OPEN: Mutex<Option<Arc<Client>>> = Mutex::const_new(None);

pub fn start(ctx: &ExtensionContext) {
    let _ = ROOT.set(ctx.clone());
}

#[derive(Debug, Clone, PartialEq)]
pub enum Trouble {
    /// Telegram's own error name without its number, and that number.
    Refused { code: i32, name: String, value: u32 },
    Offline,
    Strange,
}

impl From<InvocationError> for Trouble {
    fn from(error: InvocationError) -> Self {
        match error {
            InvocationError::Rpc(error) => Self::Refused { code: error.code, name: error.name, value: error.value.unwrap_or(0) },
            InvocationError::Io(_) | InvocationError::Dropped(_) | InvocationError::Transport(_) => Self::Offline,
            _ => Self::Strange,
        }
    }
}

impl Trouble {
    pub fn is(&self, wanted: &str) -> bool {
        matches!(self, Self::Refused { name, .. } if name == wanted)
    }

    /// Whether this sign-in is over and a new one is needed.
    pub fn signed_out(&self) -> bool {
        const OVER: [&str; 6] =
            ["AUTH_KEY_UNREGISTERED", "AUTH_KEY_INVALID", "AUTH_KEY_DUPLICATED", "SESSION_EXPIRED", "SESSION_REVOKED", "USER_DEACTIVATED"];
        OVER.iter().any(|name| self.is(name))
    }
}

fn wait(seconds: u32) -> String {
    match seconds {
        0..=1 => "a moment".into(),
        2..=59 => format!("{seconds} seconds"),
        60..=5399 => format!("{} minutes", seconds.div_ceil(60)),
        _ => format!("{} hours", seconds.div_ceil(3600)),
    }
}

impl From<Trouble> for Fault {
    fn from(trouble: Trouble) -> Self {
        let signed_out = trouble.signed_out();
        let (name, value) = match trouble {
            Trouble::Offline => return Fault::titled("No Connection", "Telegram could not be reached. Check your connection and try again."),
            Trouble::Strange => return Fault::titled("Unreadable Answer", "Telegram sent something this extension does not understand. Try again later."),
            Trouble::Refused { name, value, .. } => (name, value),
        };
        if signed_out {
            return Fault::titled("Signed Out", "Telegram ended this sign-in. Sign in again.");
        }
        let (title, message) = match name.as_str() {
            "API_ID_INVALID" | "CONNECTION_API_ID_INVALID" | "API_ID_PUBLISHED_FLOOD" => {
                return Fault::setup("Check API ID and API Hash", "Telegram does not accept the API ID and API Hash from the settings.", Some(("Get API ID and Hash", APPS_PAGE)));
            }
            "FLOOD_WAIT" | "FLOOD_PREMIUM_WAIT" => ("Too Many Requests", format!("Telegram asks you to wait {} before the next request.", wait(value))),
            "SLOWMODE_WAIT" => ("Slow Mode", format!("This group allows your next message in {}.", wait(value))),
            "PEER_FLOOD" => ("Sending Is Limited", "Telegram limits this account because of too many messages to strangers.".into()),
            "PASSWORD_HASH_INVALID" => ("Wrong Password", "This is not the password of your two-step verification.".into()),
            "AUTH_TOKEN_EXPIRED" | "AUTH_TOKEN_INVALID" | "AUTH_TOKEN_ALREADY_ACCEPTED" => ("QR Code Expired", "Start again to get a new QR code.".into()),
            "CHAT_WRITE_FORBIDDEN" | "CHAT_ADMIN_REQUIRED" | "USER_BANNED_IN_CHANNEL" | "CHAT_RESTRICTED" | "CHAT_GUEST_SEND_FORBIDDEN" => {
                ("Not Allowed Here", "You may not write in this chat.".into())
            }
            "USER_IS_BLOCKED" | "YOU_BLOCKED_USER" => ("Blocked", "You or this person blocked the other one.".into()),
            "PRIVACY_PREMIUM_REQUIRED" => ("Not Allowed Here", "This person accepts messages only from contacts and Premium users.".into()),
            "ALLOW_PAYMENT_REQUIRED" => ("Paid Messages", "This chat asks for Telegram Stars per message. Send it in Telegram.".into()),
            "CHANNEL_PRIVATE" | "PEER_ID_INVALID" | "CHANNEL_INVALID" | "CHAT_ID_INVALID" => ("Chat Not Available", "You are no longer in this chat, or it does not exist any more.".into()),
            "MESSAGE_TOO_LONG" | "MEDIA_CAPTION_TOO_LONG" => ("Text Too Long", "Telegram does not accept a text this long. Shorten it.".into()),
            "FILE_REFERENCE_EXPIRED" | "FILE_REFERENCE_INVALID" | "FILE_ID_INVALID" => ("Outdated File", "Refresh the messages, then open the file again.".into()),
            name if name.starts_with("CHAT_SEND_") => ("Not Allowed Here", "This chat does not allow this kind of message.".into()),
            name => {
                let shown: String = name.chars().filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_').take(60).collect();
                ("Request Refused", format!("Telegram refused this request ({shown})."))
            }
        };
        Fault::titled(title, message)
    }
}

pub struct Settings {
    pub api_id: i32,
    pub api_hash: String,
}

impl Settings {
    pub fn read(preferences: &Value) -> Result<Self, Fault> {
        let link = Some(("Get API ID and Hash", APPS_PAGE));
        let (id, hash) = (text(preferences, "apiId").trim(), text(preferences, "apiHash").trim());
        if id.is_empty() || hash.is_empty() {
            return Err(Fault::setup("API ID and Hash Needed", "Create an app at my.telegram.org, then enter its API ID and API Hash in the extension settings.", link));
        }
        let api_id = id.parse::<i32>().ok().filter(|id| *id > 0);
        let Some(api_id) = api_id.filter(|_| hash.len() == 32 && hash.bytes().all(|b| b.is_ascii_hexdigit())) else {
            return Err(Fault::setup("Check API ID and API Hash", "The API ID is a number and the API Hash has 32 letters and digits.", link));
        };
        Ok(Self { api_id, api_hash: hash.to_lowercase() })
    }

    /// Ties a saved session to the application it was made with, without revealing it.
    fn mark(&self) -> String {
        Sha256::digest(format!("{}\n{}", self.api_id, self.api_hash)).iter().take(12).map(|b| format!("{b:02x}")).collect()
    }
}

pub struct Client {
    pub settings: Settings,
    session: Arc<MemorySession>,
    wire: wire::Wire,
    /// The name of the account, once it is known.
    pub name: std::sync::Mutex<String>,
}

fn addresses(saved: &Value) -> SessionData {
    let mut data = SessionData::default();
    if let Some(home) = saved["home"].as_i64().and_then(|id| i32::try_from(id).ok()) {
        data.home_dc = home;
    }
    for entry in array(&saved["servers"]) {
        let id = entry["id"].as_i64().and_then(|id| i32::try_from(id).ok());
        let (Some(id), Ok(ipv4), Ok(ipv6)) = (id, text(entry, "ipv4").parse(), text(entry, "ipv6").parse()) else { continue };
        let auth_key = BASE64.decode(text(entry, "key")).ok().and_then(|key| key.try_into().ok());
        data.dc_options.insert(id, DcOption { id, ipv4, ipv6, auth_key });
    }
    data
}

impl Client {
    fn connect(settings: Settings, saved: &Value) -> Result<(Arc<Self>, mpsc::Receiver<()>), Fault> {
        let session = Arc::new(MemorySession::from(addresses(saved)));
        let root = ROOT.get().ok_or("Tezbar did not start this extension correctly")?;
        let (wire, changes) = wire::Wire::connect(root, &session, settings.api_id)?;
        let name = std::sync::Mutex::new(text(saved, "name").to_owned());
        Ok((Arc::new(Self { settings, session, wire, name }), changes))
    }

    /// A client for signing in. It takes over a sign-in that waits for the second password.
    pub async fn fresh(ctx: &ExtensionContext, settings: Settings) -> Result<(Arc<Self>, mpsc::Receiver<()>), Fault> {
        let saved = secrets::load(ctx, PENDING).await.unwrap_or_else(|_| json!({}));
        let known = saved["mark"] == settings.mark();
        Self::connect(settings, if known { &saved } else { &Value::Null })
    }

    /// The client of the signed-in account, or `None` when nobody is signed in.
    pub async fn signed_in(ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Arc<Self>>, Fault> {
        let settings = Settings::read(preferences)?;
        let mark = settings.mark();
        let mut open = OPEN.lock().await;
        if let Some(client) = open.as_ref().filter(|c| c.settings.mark() == mark && !c.wire.closed()) {
            return Ok(Some(client.clone()));
        }
        let saved = secrets::load(ctx, SESSION).await?;
        if saved["mark"] != mark {
            return Ok(None);
        }
        let (client, _) = Self::connect(settings, &saved)?;
        *open = Some(client.clone());
        Ok(Some(client))
    }

    /// Makes this the client of the signed-in account.
    pub async fn adopt(self: &Arc<Self>, ctx: &ExtensionContext) -> Result<(), Fault> {
        self.save(ctx, SESSION).await?;
        *OPEN.lock().await = Some(self.clone());
        secrets::remove(ctx, PENDING).await?;
        Ok(())
    }

    /// What `addresses` reads again.
    fn saved(&self) -> Value {
        let mut servers = vec![];
        for id in 1..=5 {
            let Ok(Some(dc)) = self.session.dc_option(id) else { continue };
            servers.push(json!({"id": id, "ipv4": dc.ipv4.to_string(), "ipv6": dc.ipv6.to_string(), "key": dc.auth_key.map(|key| BASE64.encode(key))}));
        }
        let account = self.name.lock().map(|name| name.clone()).unwrap_or_default();
        json!({"mark": self.settings.mark(), "home": self.home(), "servers": servers, "name": account})
    }

    /// Saves addresses and access keys, encrypted.
    pub async fn save(&self, ctx: &ExtensionContext, name: &'static str) -> Result<(), Fault> {
        let value = self.saved();
        secrets::update(ctx, name, move |store| {
            *store = value;
            Ok(())
        })
        .await?;
        Ok(())
    }

    pub fn home(&self) -> i32 {
        self.session.home_dc_id().unwrap_or(2)
    }

    /// The account lives on another server.
    pub async fn move_home(&self, dc: i32) -> Result<(), Trouble> {
        if !matches!(self.session.dc_option(dc), Ok(Some(_))) {
            return Err(Trouble::Strange);
        }
        self.wire.hang_up(self.home());
        self.session.set_home_dc_id(dc).await.map_err(|_| Trouble::Strange)
    }

    /// Asks the server the account lives on.
    pub async fn ask<R: RemoteCall>(&self, request: &R) -> Result<R::Return, Trouble> {
        self.ask_at(self.home(), request).await
    }

    /// Asks one server. A lost connection and a short wait are dealt with once. Repeating is safe:
    /// a message carries its own number, which Telegram accepts only once.
    pub async fn ask_at<R: RemoteCall>(&self, dc: i32, request: &R) -> Result<R::Return, Trouble> {
        let body = request.to_bytes();
        let mut tries = 0;
        loop {
            tries += 1;
            let trouble = match self.wire.send(&self.session, dc, body.clone()).await {
                Ok(bytes) => return R::Return::from_bytes(&bytes).map_err(|_| Trouble::Strange),
                Err(error) => Trouble::from(error),
            };
            let pause = match &trouble {
                Trouble::Offline => {
                    self.wire.hang_up(dc);
                    0
                }
                Trouble::Refused { code: 420, value, .. } if (1..=3).contains(value) => u64::from(*value),
                _ => return Err(trouble),
            };
            if tries > 1 {
                return Err(trouble);
            }
            tokio::time::sleep(Duration::from_millis(pause * 1000 + 100)).await;
        }
    }

    /// Lets another server, which holds a file, know who is asking.
    pub async fn introduce(&self, dc: i32) -> Result<(), Trouble> {
        let tl::enums::auth::ExportedAuthorization::Authorization(pass) = self.ask(&tl::functions::auth::ExportAuthorization { dc_id: dc }).await?;
        self.ask_at(dc, &tl::functions::auth::ImportAuthorization { id: pass.id, bytes: pass.bytes }).await.map(|_| ())
    }

    pub fn close(&self) {
        self.wire.close();
    }
}

/// Forgets the account on this computer.
pub async fn forget(ctx: &ExtensionContext) -> Result<(), Fault> {
    if let Some(client) = OPEN.lock().await.take() {
        client.close();
    }
    secrets::remove(ctx, SESSION).await?;
    secrets::remove(ctx, PENDING).await?;
    Ok(())
}

/// A name for people to read, cleaned of line breaks.
pub fn person(first: Option<&str>, last: Option<&str>) -> String {
    ui::clean_line(&format!("{} {}", first.unwrap_or_default(), last.unwrap_or_default()), 300)
}

#[cfg(not(feature = "fixture-network"))]
mod wire {
    use super::*;
    use grammers_mtsender::{ConnectionParams, NoRetries, SenderPool, SenderPoolHandle};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    pub struct Wire {
        /// The connections in use, and how often they were replaced.
        line: Mutex<(u64, SenderPoolHandle)>,
        pools: mpsc::UnboundedSender<SenderPool>,
        api_id: i32,
        /// How long one try may take.
        pub patience: Duration,
    }

    pub fn parameters() -> ConnectionParams {
        ConnectionParams {
            device_model: "Tezbar".into(),
            app_version: env!("CARGO_PKG_VERSION").into(),
            retry_policy: Box::new(NoRetries),
            ..ConnectionParams::default()
        }
    }

    fn pool(session: &Arc<MemorySession>, api_id: i32) -> SenderPool {
        SenderPool::with_configuration(session.clone(), api_id, parameters())
    }

    impl Wire {
        /// The receiver gets something whenever Telegram reports news on its own.
        pub fn connect(root: &ExtensionContext, session: &Arc<MemorySession>, api_id: i32) -> Result<(Self, mpsc::Receiver<()>), Fault> {
            let first = pool(session, api_id);
            let line = Mutex::new((0, first.handle.thin.clone()));
            let (news, changes) = mpsc::channel(4);
            let (pools, mut fresh) = mpsc::unbounded_channel();
            root.spawn(async move {
                let mut next = Some(first);
                // Nothing follows once the client is gone, also when nobody said goodbye.
                while let Some(SenderPool { runner, mut updates, .. }) = next {
                    let work = runner.run();
                    tokio::pin!(work);
                    next = loop {
                        tokio::select! {
                            _ = &mut work => return,
                            pool = fresh.recv() => break pool,
                            update = updates.recv() => {
                                if update.is_some() {
                                    let _ = news.try_send(());
                                }
                            }
                        }
                    };
                }
            })?;
            Ok((Self { line, pools, api_id, patience: Duration::from_secs(20) }, changes))
        }

        fn line(&self) -> MutexGuard<'_, (u64, SenderPoolHandle)> {
            self.line.lock().unwrap_or_else(PoisonError::into_inner)
        }

        pub async fn send(&self, session: &Arc<MemorySession>, dc: i32, body: Vec<u8>) -> Result<Vec<u8>, InvocationError> {
            let (turn, line) = self.line().clone();
            match tokio::time::timeout(self.patience, line.raw_invoke_in_dc(dc, body)).await {
                Ok(answer) => answer,
                Err(_) => {
                    self.replace(turn, session);
                    Err(InvocationError::Io(std::io::ErrorKind::TimedOut.into()))
                }
            }
        }

        /// A pool takes no orders, not even to hang up, while it waits for a server to accept a
        /// connection. So a silent server costs the whole pool. The access keys are in the session.
        fn replace(&self, turn: u64, session: &Arc<MemorySession>) {
            let mut line = self.line();
            if line.0 == turn {
                let new = pool(session, self.api_id);
                *line = (turn + 1, new.handle.thin.clone());
                let _ = self.pools.send(new);
            }
        }

        pub fn hang_up(&self, dc: i32) {
            self.line().1.disconnect_from_dc(dc);
        }

        pub fn close(&self) {
            self.line().1.quit();
        }

        pub fn closed(&self) -> bool {
            self.pools.is_closed()
        }
    }
}

/// Test builds send the same bytes to the local fixture server instead of an encrypted connection.
#[cfg(feature = "fixture-network")]
mod wire {
    use super::*;
    use grammers_mtsender::RpcError;
    use tezbar_port_kit::web::{Body, Request};

    pub struct Wire(std::sync::atomic::AtomicBool);

    impl Wire {
        pub fn connect(_: &ExtensionContext, _: &Arc<MemorySession>, _: i32) -> Result<(Self, mpsc::Receiver<()>), Fault> {
            Ok((Self(Default::default()), mpsc::channel(1).1))
        }

        pub async fn send(&self, session: &Arc<MemorySession>, dc: i32, body: Vec<u8>) -> Result<Vec<u8>, InvocationError> {
            let lost = |_| InvocationError::Io(std::io::Error::other("offline"));
            // A real connection leaves an access key behind; so does this one.
            if let Ok(Some(mut option)) = session.dc_option(dc) {
                if option.auth_key.is_none() {
                    option.auth_key = Some([u8::try_from(dc).unwrap_or(9); 256]);
                    session.set_dc_option(&option).await.map_err(|_| InvocationError::InvalidDc)?;
                }
            }
            let request = Request::post(format!("https://telegram.fixture/{dc}"), Value::Null).body(Body::Bytes(body, "application/octet-stream".into()));
            let reply = request.send().await.map_err(lost)?;
            if reply.ok() {
                return Ok(reply.body);
            }
            let error = reply.json().map_err(lost)?;
            let code = i32::from(reply.status);
            let value = error["value"].as_u64().and_then(|v| u32::try_from(v).ok());
            Err(InvocationError::Rpc(RpcError { code, name: text(&error, "name").into(), value, caused_by: None }))
        }

        pub fn hang_up(&self, _: i32) {}

        pub fn close(&self) {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        }

        pub fn closed(&self) -> bool {
            self.0.load(std::sync::atomic::Ordering::Relaxed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_must_look_like_an_application() {
        let read = |id: &str, hash: &str| Settings::read(&json!({"apiId": id, "apiHash": hash}));
        let good = read(" 12345 ", "0123456789ABCDEF0123456789abcdef").ok().unwrap();
        assert_eq!((good.api_id, good.api_hash.as_str()), (12345, "0123456789abcdef0123456789abcdef"));
        assert!(!good.mark().contains("0123456789"));
        for (id, hash) in [("", ""), ("abc", "0123456789abcdef0123456789abcdef"), ("-1", "0123456789abcdef0123456789abcdef"), ("1", "привет"), ("99999999999", "0123456789abcdef0123456789abcdef")] {
            assert!(read(id, hash).err().unwrap().settings, "{id}");
        }
    }

    #[test]
    fn a_session_survives_saving_and_nonsense_is_ignored() {
        let key = BASE64.encode([7u8; 256]);
        let saved = json!({"home": 4, "servers": [
            {"id": 4, "ipv4": "149.154.167.92:443", "ipv6": "[2001:67c:4e8:f004::a]:443", "key": key},
            {"id": 3, "ipv4": "nonsense", "ipv6": "", "key": key}, 5,
            {"id": 1, "ipv4": "149.154.175.53:443", "ipv6": "[2001:b28:f23d:f001::a]:443", "key": "c2hvcnQ="},
        ]});
        let data = addresses(&saved);
        assert_eq!((data.home_dc, data.dc_options[&4].auth_key), (4, Some([7; 256])));
        assert_eq!((data.dc_options[&1].auth_key, data.dc_options[&3].auth_key, data.dc_options.len()), (None, None, 5));
        assert_eq!(addresses(&Value::Null).home_dc, 2);
    }

    #[test]
    fn refusals_become_sentences() {
        let refused = |name: &str, value| Trouble::Refused { code: 400, name: name.into(), value };
        assert!(Fault::from(refused("FLOOD_WAIT", 31)).message.contains("31 seconds"));
        assert!(Fault::from(refused("FLOOD_WAIT", 61)).message.contains("2 minutes"));
        assert!(Fault::from(refused("API_ID_INVALID", 0)).settings);
        assert!(Fault::from(refused("CONNECTION_API_ID_INVALID", 0)).settings);
        assert!(refused("SESSION_REVOKED", 0).signed_out() && !Trouble::Offline.signed_out());
        assert!(Fault::from(refused("NEW_<b>_THING", 0)).message.contains("(NEW_b_THING)") || Fault::from(refused("NEW_<b>_THING", 0)).message.contains("(NEW__THING)"));
        assert_eq!(person(Some("Анна"), Some("\n")), "Анна");
    }

    /// A client whose server 2 is at the given address, on the same code as in the extension.
    #[cfg(not(feature = "fixture-network"))]
    fn client_at(address: &str) -> Arc<Client> {
        use tezbar_extension_sdk::{ExtensionPaths, TestContext};
        static HOST: OnceLock<TestContext> = OnceLock::new();
        start(&HOST.get_or_init(|| TestContext::new(ExtensionPaths::default(), &[])).context);
        let server = json!({"id": 2, "ipv4": address, "ipv6": "[::1]:1", "key": null});
        // Nobody's application: zero is not a number Telegram gives out.
        let settings = Settings { api_id: 0, api_hash: String::new() };
        Client::connect(settings, &json!({"home": 2, "servers": [server]})).ok().unwrap().0
    }

    #[cfg(not(feature = "fixture-network"))]
    async fn unreachable(client: &Client) -> Duration {
        let began = std::time::Instant::now();
        let trouble = client.ask(&tl::functions::help::GetNearestDc {}).await.err().unwrap();
        assert_eq!(trouble, Trouble::Offline);
        let fault = Fault::from(trouble);
        assert!(fault.message.contains("could not be reached"), "{}", fault.message);
        began.elapsed()
    }

    #[cfg(not(feature = "fixture-network"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_or_closed_server_does_not_block_the_next_try() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let silent = tokio::spawn(async move {
            let mut open = vec![];
            while let Ok((stream, _)) = listener.accept().await {
                counter.fetch_add(1, Ordering::SeqCst);
                open.push(stream);
            }
        });
        let mut client = client_at(&address);
        Arc::get_mut(&mut client).unwrap().wire.patience = Duration::from_millis(500);
        let took = unreachable(&client).await;
        assert!(took < Duration::from_secs(5), "{took:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "the second try must be a new connection");
        assert!(!client.wire.closed());

        // Now the port is closed. The same client notices at once.
        silent.abort();
        let _ = silent.await;
        Arc::get_mut(&mut client).unwrap().wire.patience = Duration::from_secs(20);
        let took = unreachable(&client).await;
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    /// Connects to Telegram's public test server three times, and to an address nobody has. No
    /// account, no application. `cargo test --lib the_real_connection_works -- --ignored --nocapture`
    #[cfg(not(feature = "fixture-network"))]
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs the internet"]
    async fn the_real_connection_works() {
        use grammers_mtsender::{connect, connect_with_auth, ServerAddr};
        const TEST_SERVER: &str = "149.154.167.40:443";
        const LIMIT: Duration = Duration::from_secs(20);
        let real = async {
            // The whole way of the extension. The server greets only registered applications, so its
            // refusal, which arrives encrypted, is the right answer to number zero.
            let client = client_at(TEST_SERVER);
            let began = std::time::Instant::now();
            let refused = client.ask(&tl::functions::help::GetNearestDc {}).await.err().unwrap();
            println!("through the client, after {:?}: {refused:?}", began.elapsed());
            assert!(refused.is("CONNECTION_API_ID_INVALID"));
            assert!(Fault::from(refused).settings);
            client.close();

            // A ping needs no application. These are the functions the pool itself connects with.
            let server = || ServerAddr::Tcp { address: TEST_SERVER.parse().unwrap() };
            let transport = || (wire::parameters().transport)();
            let mut line = tokio::time::timeout(LIMIT, connect(transport(), server())).await.unwrap().unwrap();
            let ping = tl::functions::PingDelayDisconnect { ping_id: 0x7e2b, disconnect_delay: 30 };
            let tl::enums::Pong::Pong(pong) = tokio::time::timeout(LIMIT, line.invoke(&ping)).await.unwrap().unwrap();
            assert_eq!(pong.ping_id, 0x7e2b);
            println!("new access key: ping answered");

            // The key survives the form it is saved in and opens the next connection.
            let mut option = client.session.dc_option(2).unwrap().unwrap();
            option.auth_key = Some(line.auth_key());
            client.session.set_dc_option(&option).await.unwrap();
            drop(line);
            let key = addresses(&client.saved()).dc_options[&2].auth_key.unwrap();
            let mut line = tokio::time::timeout(LIMIT, connect_with_auth(transport(), server(), key)).await.unwrap().unwrap();
            let tl::enums::Pong::Pong(pong) = tokio::time::timeout(LIMIT, line.invoke(&tl::functions::Ping { ping_id: 5 })).await.unwrap().unwrap();
            assert_eq!(pong.ping_id, 5);
            println!("saved access key: ping answered");
        };
        let silent = async {
            // Reserved for documentation, so no computer has it.
            let took = unreachable(&client_at("192.0.2.1:443")).await;
            println!("silent address: gave up after {took:?}");
            assert!(took < Duration::from_secs(45), "{took:?}");
        };
        let closed = async {
            let took = unreachable(&client_at("127.0.0.1:1")).await;
            println!("closed port: gave up after {took:?}");
            assert!(took < Duration::from_secs(10), "{took:?}");
        };
        tokio::join!(real, silent, closed);
    }
}
