//! The connection to an OpenClaw Gateway: where it is, who this computer is to it, and its
//! WebSocket protocol (version 4, JSON frames).
use crate::{kit, secrets, task::Fault};
use base64::{engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}, Engine};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::HeaderValue;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    path::PathBuf,
    process::Stdio,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite},
    time::timeout,
};
use tokio_tungstenite::{
    tungstenite::{
        handshake::derive_accept_key,
        protocol::{Role, WebSocketConfig},
        Error as WsError, Message,
    },
    WebSocketStream,
};
use url::Url;

const LOOPBACK: &str = "ws://127.0.0.1:18789";
const HANDSHAKE: Duration = Duration::from_secs(15);
const REQUEST: Duration = Duration::from_secs(30);
const ANSWER: Duration = Duration::from_secs(300);
const SIGN_IN: Duration = Duration::from_secs(280);
const MAX_FRAME: usize = 25 * 1024 * 1024;
const MAX_CONFIG: u64 = 4 * 1024 * 1024;
const PLATFORM: &str = if cfg!(windows) { "win32" } else { "darwin" };
const FAMILY: &str = if cfg!(windows) { "Windows" } else { "Mac" };

/// The way out of a failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Way {
    Retry,
    Settings,
    /// The Gateway has to let this computer in. Holds the id of the request.
    Approve(String),
    SignIn,
    Install,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trouble {
    pub text: String,
    pub way: Way,
}

impl Trouble {
    fn settings(text: impl Into<String>) -> Self {
        Trouble { text: text.into(), way: Way::Settings }
    }
}

impl From<String> for Trouble {
    fn from(text: String) -> Self {
        Trouble { text, way: Way::Retry }
    }
}

impl From<&str> for Trouble {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl From<Fault> for Trouble {
    fn from(fault: Fault) -> Self {
        fault.text.into()
    }
}

impl From<Trouble> for Fault {
    fn from(trouble: Trouble) -> Self {
        Fault { key: trouble.way == Way::Settings, text: trouble.text }
    }
}

pub fn approval(id: &str) -> String {
    format!("openclaw devices approve {id}")
}

// ---- Where the Gateway is

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Config,
    Local,
    Network,
    Tailscale,
    Cloudflare,
}

impl Mode {
    fn of(name: &str) -> Option<Self> {
        Some(match name {
            "config" => Mode::Config,
            "local" => Mode::Local,
            "network" => Mode::Network,
            "tailscale" => Mode::Tailscale,
            "cloudflare" => Mode::Cloudflare,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Config => "OpenClaw Configuration",
            Mode::Local => "Local Gateway",
            Mode::Network => "Local Network",
            Mode::Tailscale => "Tailscale",
            Mode::Cloudflare => "Cloudflare Tunnel and Access",
        }
    }
}

/// How to get past the server in front of the Gateway.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edge {
    Open,
    Browser,
    Service { id: String, secret: String },
}

#[derive(Clone, Debug)]
pub struct Target {
    pub mode: Mode,
    pub url: Url,
    pub agent: String,
    pub edge: Edge,
    token: String,
    password: String,
}

/// The address without a slash at the end of its path. Addresses are compared and saved this way.
fn trimmed(url: &Url) -> String {
    let text = url.as_str();
    let end = text.find(['?', '#']).unwrap_or(text.len());
    let path = &text[..end];
    format!("{}{}", path.strip_suffix('/').unwrap_or(path), &text[end..])
}

impl Target {
    pub fn address(&self) -> String {
        trimmed(&self.url)
    }

    /// The Control UI of the Gateway.
    pub fn web(&self) -> String {
        let mut url = self.url.clone();
        let _ = url.set_scheme(if url.scheme() == "wss" { "https" } else { "http" });
        trimmed(&url)
    }

    /// The address for the screen. What follows "?" or "#" can be private.
    pub fn shown(&self) -> String {
        let mut url = self.url.clone();
        url.set_query(None);
        url.set_fragment(None);
        trimmed(&url)
    }
}

fn parse(address: &str) -> Result<Url, Trouble> {
    const WRONG: &str = "The Gateway URL in the extension settings is not a valid address. It looks like wss://gateway.example.com.";
    let address = address.trim();
    let full = if address.contains("://") { address.to_owned() } else { format!("wss://{address}") };
    let mut url = Url::parse(&full).map_err(|_| Trouble::settings(WRONG))?;
    match url.scheme() {
        "http" => url.set_scheme("ws").map_err(|()| Trouble::settings(WRONG))?,
        "https" => url.set_scheme("wss").map_err(|()| Trouble::settings(WRONG))?,
        "ws" | "wss" => {}
        _ => return Err(Trouble::settings("The Gateway URL must begin with wss://.")),
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(Trouble::settings(WRONG));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Trouble::settings("The Gateway URL must not contain a user name or password. Use the token field instead."));
    }
    Ok(url)
}

fn is_loopback(url: &Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

/// Works out the Gateway from the settings and OpenClaw's own file, whose content is `file`.
/// Credentials of the file only go to the Gateway they belong to.
fn resolve(preferences: &Value, file: Option<&Value>) -> Result<Target, Trouble> {
    let setting = |name: &str| ui::text(preferences, name).trim().to_owned();
    let mode = Mode::of(&setting("connectionMode"))
        .ok_or_else(|| Trouble::settings("Choose in the extension settings how to connect to your OpenClaw Gateway."))?;
    let gateway = file.map(|f| &f["gateway"]).filter(|g| g.is_object());
    let none = Value::Null;
    let gateway = gateway.unwrap_or(&none);
    let remote = || match ui::text(&gateway["remote"], "url").trim() {
        "" => Ok(None),
        address => parse(address).map(Some).map_err(|_| Trouble::from("The address gateway.remote.url in the OpenClaw configuration is not valid.")),
    };
    let home = || Url::parse(LOOPBACK).map_err(|_| Trouble::from("The local address is not valid"));

    let (url, credentials) = match mode {
        Mode::Local => (home()?, &gateway["auth"]),
        Mode::Config if gateway.is_null() => {
            return Err(Trouble::settings("There is no OpenClaw configuration at ~/.openclaw/openclaw.json. Set up OpenClaw, or choose another way to connect."));
        }
        Mode::Config if gateway["mode"] == "remote" => {
            let url = remote()?.ok_or("OpenClaw is set to a remote Gateway, but its configuration has no gateway.remote.url.")?;
            if url.scheme() != "wss" && !is_loopback(&url) {
                return Err("The address gateway.remote.url in the OpenClaw configuration must begin with wss://.".into());
            }
            (url, &gateway["remote"])
        }
        Mode::Config => (home()?, &gateway["auth"]),
        Mode::Network | Mode::Tailscale | Mode::Cloudflare => {
            let endpoint = setting("endpoint");
            let url = if endpoint.is_empty() { remote()? } else { Some(parse(&endpoint)?) };
            let url = url.ok_or_else(|| Trouble::settings(format!("Enter the Gateway URL for “{}” in the extension settings.", mode.label())))?;
            if url.scheme() != "wss" {
                return Err(Trouble::settings("A Gateway on another computer needs a secure address that begins with wss://."));
            }
            if mode == Mode::Network && is_loopback(&url) {
                return Err(Trouble::settings("“Local Network” needs the name or address of the other computer. For this computer choose the local Gateway."));
            }
            let same = remote().ok().flatten().is_some_and(|known| trimmed(&known) == trimmed(&url));
            (url, if same { &gateway["remote"] } else { &none })
        }
    };
    // A value like "${NAME}" stands for a variable that only OpenClaw knows.
    let saved = |name: &str| Some(ui::text(credentials, name).trim()).filter(|v| !v.starts_with("${")).unwrap_or_default().to_owned();
    let or = |own: String, other: String| if own.is_empty() { other } else { own };

    let edge = match (mode, setting("cloudflareAuthMode").as_str()) {
        (Mode::Cloudflare, "service-token") => {
            let (id, secret) = (setting("cloudflareAccessClientId"), setting("cloudflareAccessClientSecret"));
            if id.is_empty() || secret.is_empty() {
                return Err(Trouble::settings("Enter both the client ID and the client secret of the Cloudflare service token in the extension settings."));
            }
            Edge::Service { id, secret }
        }
        (Mode::Cloudflare, _) => Edge::Browser,
        _ => Edge::Open,
    };
    Ok(Target {
        mode,
        url,
        agent: or(setting("agentId"), "main".into()),
        edge,
        token: or(setting("token"), saved("token")),
        password: or(setting("password"), saved("password")),
    })
}

#[cfg(not(any(test, feature = "fixture-network")))]
fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

/// Test builds never look into the real home folder.
#[cfg(any(test, feature = "fixture-network"))]
fn home() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_PORT_HOME").map(PathBuf::from)
}

pub async fn target(preferences: &Value) -> Result<Target, Trouble> {
    let mut file = None;
    if let Some(home) = home() {
        let path = home.join(".openclaw").join("openclaw.json");
        let unreadable = || Trouble::from("Tezbar could not read ~/.openclaw/openclaw.json. Check the file.");
        match tokio::fs::metadata(&path).await {
            Ok(about) if about.len() > MAX_CONFIG => return Err(unreadable()),
            Ok(_) => {
                let text = tokio::fs::read_to_string(&path).await.map_err(|_| unreadable())?;
                file = Some(json5::from_str::<Value>(text.trim_start_matches('\u{feff}')).map_err(|_| unreadable())?);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(unreadable()),
        }
    }
    resolve(preferences, file.as_ref())
}

// ---- Cloudflare Access

fn cloudflared() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(not(windows)) {
        &["cloudflared"]
    } else if cfg!(feature = "fixture-network") {
        &["cloudflared.exe", "cloudflared.cmd"]
    } else {
        &["cloudflared.exe"]
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut folders: Vec<PathBuf> = std::env::split_paths(&path).filter(|folder| folder.is_absolute()).collect();
    // An app that was not started from a terminal does not have these in its PATH.
    if cfg!(all(target_os = "macos", not(feature = "fixture-network"))) {
        folders.extend(["/opt/homebrew/bin".into(), "/usr/local/bin".into()]);
    }
    folders.iter().flat_map(|folder| names.iter().map(|name| folder.join(name))).find(|file| file.is_file())
}

/// Runs cloudflared and returns the sign-in it prints. Its output is private, so no error shows it.
async fn access(arguments: &[&str], limit: Duration) -> Result<String, Trouble> {
    let program = cloudflared().ok_or(Trouble {
        text: "Signing in to Cloudflare Access needs the program cloudflared. Install it and try again.".into(),
        way: Way::Install,
    })?;
    let mut command = tokio::process::Command::new(program);
    command.arg("access").args(arguments).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let again = |text: &str| Trouble { text: text.into(), way: Way::SignIn };
    let mut child = command.spawn().map_err(|_| Trouble::from("cloudflared could not be started"))?;
    let mut output = vec![];
    let done = timeout(limit, async {
        if let Some(pipe) = child.stdout.take() {
            pipe.take(1024 * 1024).read_to_end(&mut output).await?;
        }
        child.wait().await
    });
    let status = done.await.map_err(|_| again("Signing in to Cloudflare Access took too long. Try again."))?;
    if !status.is_ok_and(|s| s.success()) {
        return Err(again("Cloudflare Access did not let you in. Try to sign in again."));
    }
    let now = chrono::Utc::now().timestamp();
    pass(&String::from_utf8_lossy(&output), now).ok_or_else(|| again("Your sign-in to Cloudflare Access is missing or expired. Sign in again."))
}

/// The sign-in in the output of cloudflared: a token of three parts that is valid for a while.
fn pass(output: &str, now: i64) -> Option<String> {
    let valid = |word: &&str| {
        let parts: Vec<&str> = word.split('.').collect();
        let claims = (parts.len() == 3).then(|| URL_SAFE_NO_PAD.decode(parts[1].trim_end_matches('=')).ok()).flatten();
        let claims = claims.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        claims.and_then(|c| c["exp"].as_i64()).is_some_and(|end| end > now.saturating_add(30))
    };
    output.split_whitespace().find(valid).map(str::to_owned)
}

/// Opens the browser for the sign-in at Cloudflare and waits for it. cloudflared keeps the result.
pub async fn sign_in(preferences: &Value) -> Result<(), Trouble> {
    let target = target(preferences).await?;
    if target.edge == Edge::Browser {
        let app = format!("--app={}", target.web());
        access(&["login", &app, "--no-verbose", "--auto-close"], SIGN_IN).await?;
    }
    Ok(())
}

/// The headers that let the connection through.
async fn passes(target: &Target) -> Result<Vec<(&'static str, HeaderValue)>, Trouble> {
    let pairs = match &target.edge {
        Edge::Open => vec![],
        Edge::Service { id, secret } => vec![("CF-Access-Client-Id", id.clone()), ("CF-Access-Client-Secret", secret.clone())],
        Edge::Browser => {
            let app = format!("--app={}", target.web());
            let token = access(&["token", &app], REQUEST).await.map_err(|trouble| match trouble.way {
                Way::Install => trouble,
                _ => Trouble { text: "Sign in to Cloudflare Access first. The command “Gateway Status” does that.".into(), way: Way::SignIn },
            })?;
            vec![("Cf-Access-Token", token)]
        }
    };
    let header = |(name, value): (&'static str, String)| {
        let mut value = HeaderValue::from_str(&value).map_err(|_| Trouble::settings("The Cloudflare service token in the extension settings contains characters it cannot have."))?;
        value.set_sensitive(true);
        Ok((name, value))
    };
    pairs.into_iter().map(header).collect()
}

// ---- Who this computer is

/// Which rights a connection asks for. Maintenance has an identity of its own, so that everything
/// else never holds its rights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Normal,
    /// Like `Normal`, for a Gateway on this computer only.
    Local,
    Maintenance,
}

impl Access {
    fn profile(self) -> &'static str {
        if self == Access::Maintenance { "maintenance" } else { "user" }
    }

    fn scopes(self) -> Vec<String> {
        let second = if self == Access::Maintenance { "operator.admin" } else { "operator.write" };
        vec!["operator.read".into(), second.into()]
    }
}

struct Identity {
    key: Ed25519KeyPair,
    instance: String,
    /// What the Gateway gave this computer after it was approved, with its rights.
    token: Option<(String, Vec<String>)>,
}

impl Identity {
    fn new(seed: &[u8], instance: &str) -> Result<Self, String> {
        let key = Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| "The saved identity of this computer is damaged")?;
        Ok(Identity { key, instance: instance.to_owned(), token: None })
    }

    fn id(&self) -> String {
        hex(&Sha256::digest(self.key.public_key().as_ref()))
    }

    fn sign(&self, text: &str) -> String {
        URL_SAFE_NO_PAD.encode(self.key.sign(text.as_bytes()).as_ref())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| "This computer gave no random numbers")?;
    Ok(bytes)
}

/// A new id for something that must not happen twice.
fn unique() -> Result<String, String> {
    random::<16>().map(|bytes| hex(&bytes))
}

const SAVED: &str = "openclaw-identity";

async fn identity(ctx: &ExtensionContext, access: Access, address: &str) -> Result<Identity, String> {
    let profile = access.profile();
    let read = |all: &Value| -> Option<Identity> {
        let own = &all[profile];
        let mut identity = Identity::new(&STANDARD.decode(ui::text(own, "seed")).ok()?, ui::text(own, "instance")).ok()?;
        let saved = &own["tokens"][address];
        if let Some(token) = saved["token"].as_str().filter(|t| !t.is_empty()) {
            let scopes = kit::list(&saved["scopes"]).iter().filter_map(|s| s.as_str().map(str::to_owned)).collect();
            identity.token = Some((token.to_owned(), scopes));
        }
        Some(identity)
    };
    if let Some(identity) = read(&secrets::load(ctx, SAVED).await?) {
        return Ok(identity);
    }
    let (seed, instance) = (STANDARD.encode(random::<32>()?), unique()?);
    let all = secrets::update(ctx, SAVED, move |all| {
        // Another window may have been faster.
        if all[profile]["seed"].as_str().is_none() {
            all[profile] = json!({"seed": seed, "instance": instance, "tokens": {}});
        }
        Ok(all.clone())
    });
    read(&all.await?).ok_or_else(|| "The saved identity of this computer is damaged".into())
}

/// Saves what the Gateway gave this computer, or forgets it.
async fn keep(ctx: &ExtensionContext, access: Access, address: &str, token: Option<(String, Vec<String>)>) -> Result<(), String> {
    let (profile, address) = (access.profile(), address.to_owned());
    let edit = move |all: &mut Value| {
        if let Some(own) = all[profile].as_object_mut() {
            let tokens = own.entry("tokens").or_insert_with(|| json!({}));
            if let Some(tokens) = tokens.as_object_mut() {
                match token {
                    Some((token, scopes)) => tokens.insert(address, json!({"token": token, "scopes": scopes})),
                    None => tokens.remove(&address),
                };
            }
        }
        Ok(())
    };
    secrets::update(ctx, SAVED, edit).await
}

// ---- The connection

trait Pipe: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Pipe for T {}
type Socket = WebSocketStream<Box<dyn Pipe>>;

const NOT_REACHED: &str = "Tezbar could not reach the Gateway. Check that it is running and that its address is right.";
const CLOSED: &str = "The Gateway closed the connection.";

#[cfg(not(any(test, feature = "fixture-network")))]
fn place(target: &Target) -> Result<String, Trouble> {
    Ok(target.web())
}

/// In test builds every address leads to the server of the test, never to a real Gateway.
#[cfg(any(test, feature = "fixture-network"))]
fn place(target: &Target) -> Result<String, Trouble> {
    let server = std::env::var("TEZBAR_PORT_GATEWAY").map_err(|_| NOT_REACHED)?;
    let host = target.url.host_str().unwrap_or_default();
    Ok(format!("http://{server}/{}{}", host.trim_matches(['[', ']']), target.url.path()))
}

/// Opens the WebSocket at the address of the Gateway.
async fn reach(target: &Target, headers: &[(&'static str, HeaderValue)]) -> Result<Socket, Trouble> {
    let mut client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).http1_only();
    if cfg!(feature = "fixture-network") || is_loopback(&target.url) {
        client = client.no_proxy();
    }
    let client = client.build().map_err(|_| "Tezbar could not prepare the connection")?;
    let key = STANDARD.encode(random::<16>()?);
    let mut request = client.get(place(target)?).header("Connection", "Upgrade").header("Upgrade", "websocket");
    request = request.header("Sec-WebSocket-Version", "13").header("Sec-WebSocket-Key", &key);
    for (name, value) in headers {
        request = request.header(*name, value.clone());
    }
    let reply = request.send().await.map_err(|error| {
        // The certificate is named somewhere in the chain of reasons.
        if format!("{error:?}").contains("InvalidCertificate") {
            "The certificate of the Gateway is not valid or not from a public authority. Tezbar does not connect to such an address."
        } else {
            NOT_REACHED
        }
    })?;
    if reply.status().as_u16() != 101 {
        return Err(refused(reply.status().as_u16(), target));
    }
    if reply.headers().get("sec-websocket-accept").is_none_or(|proof| proof != derive_accept_key(key.as_bytes()).as_str()) {
        return Err(refused(0, target));
    }
    let pipe = reply.upgrade().await.map_err(|_| CLOSED)?;
    let config = WebSocketConfig::default().max_message_size(Some(MAX_FRAME)).max_frame_size(Some(MAX_FRAME));
    Ok(WebSocketStream::from_raw_socket(Box::new(pipe) as Box<dyn Pipe>, Role::Client, Some(config)).await)
}

/// Explains why the address did not become a WebSocket connection.
fn refused(status: u16, target: &Target) -> Trouble {
    match (status, &target.edge) {
        (0..=299 | 404 | 426, _) => "The server at this address did not answer like an OpenClaw Gateway. Check the address.".into(),
        (300..=399 | 401 | 403, Edge::Browser) => Trouble { text: "Cloudflare Access did not accept your sign-in. Sign in again.".into(), way: Way::SignIn },
        (300..=399 | 401 | 403, Edge::Service { .. }) => Trouble::settings("Cloudflare Access did not accept the service token. Check it in the extension settings."),
        (300..=399, _) => format!("The address leads to another place (HTTP {status}). A sign-in page may be in front of the Gateway.").into(),
        (500..=599, _) => format!("The Gateway cannot be reached behind this address (HTTP {status}). Check that it is running.").into(),
        _ => format!("The server at this address refused the connection (HTTP {status}).").into(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Auth {
    Token,
    Password,
    Device,
    Nothing,
}

/// An error in the words of the Gateway.
struct Refusal {
    trouble: Trouble,
    code: String,
    /// The Gateway suggests the token it gave this computer.
    device: bool,
}

impl From<Trouble> for Refusal {
    fn from(trouble: Trouble) -> Self {
        Refusal { trouble, code: String::new(), device: false }
    }
}

impl From<&str> for Refusal {
    fn from(text: &str) -> Self {
        Trouble::from(text).into()
    }
}

fn hidden(text: &str, target: &Target) -> String {
    let mut text = ui::clean_line(text, 400);
    for secret in [&target.token, &target.password] {
        if !secret.is_empty() {
            text = text.replace(secret.as_str(), "[hidden]");
        }
    }
    text
}

fn refusal(error: &Value, target: &Target) -> Refusal {
    let details = &error["details"];
    let code = ui::text(details, "code");
    let said = hidden(ui::text(error, "message"), target);
    let trouble = match code {
        "PAIRING_REQUIRED" => {
            // The id goes into a command for a terminal, so it must not contain anything else.
            let id = ui::text(details, "requestId");
            let safe = !id.is_empty() && id.len() <= 200 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) && !id.starts_with('-');
            if safe {
                Trouble { text: format!("The Gateway has to approve this computer first. Run this on the computer with the Gateway, then try again: {}", approval(id)), way: Way::Approve(id.to_owned()) }
            } else {
                "The Gateway has to approve this computer first. Run “openclaw devices list” on the computer with the Gateway, approve the request and try again.".into()
            }
        }
        "AUTH_SCOPE_MISMATCH" | "MISSING_SCOPE" => "The Gateway approved this computer with fewer rights than this needs. Approve it again with “openclaw devices list”.".into(),
        "OPERATOR_ACCESS_DENIED" => "Your account may not use this Gateway. Ask its administrator.".into(),
        _ if code.starts_with("AUTH_") && !code.contains("RATE") => {
            Trouble::settings("The Gateway did not accept the sign-in. Check the Gateway token or password in the extension settings.")
        }
        _ if said.is_empty() => "The Gateway refused this without a reason.".into(),
        _ => format!("The Gateway refused this: {said}").into(),
    };
    Refusal { trouble, code: code.to_owned(), device: details["canRetryWithDeviceToken"] == true }
}

pub struct Client {
    socket: Socket,
    target: Target,
    hello: Value,
    /// Chat events that came while something else was awaited.
    events: VecDeque<Value>,
    next: u64,
    latency: Duration,
}

pub async fn connect(ctx: &ExtensionContext, preferences: &Value, access: Access) -> Result<Client, Trouble> {
    let target = target(preferences).await?;
    if access != Access::Normal && target.mode != Mode::Local {
        return Err(Trouble::settings("This works with a Gateway on this computer only. Choose the local Gateway in the extension settings."));
    }
    let address = target.address();
    let mut me = identity(ctx, access, &address).await?;
    let headers = passes(&target).await?;
    let mut auth = match (target.token.is_empty(), target.password.is_empty(), &me.token) {
        (false, _, _) => Auth::Token,
        (_, false, _) => Auth::Password,
        (_, _, Some(_)) => Auth::Device,
        _ => Auth::Nothing,
    };
    let mut again = false;
    loop {
        let since = Instant::now();
        let attempt = async {
            let socket = reach(&target, &headers).await?;
            Client::open(socket, &target, &me, auth, access).await
        };
        let refusal = match timeout(HANDSHAKE, attempt).await {
            Err(_) => return Err("The Gateway did not answer in time. Check that it is running.".into()),
            Ok(Ok(mut client)) => {
                client.latency = since.elapsed();
                let given = &client.hello["auth"];
                if let Some(token) = given["deviceToken"].as_str().filter(|t| !t.is_empty()) {
                    if me.token.as_ref().is_none_or(|(known, _)| known != token) {
                        let scopes = kit::list(&given["scopes"]).iter().filter_map(|s| s.as_str().map(str::to_owned)).collect();
                        keep(ctx, access, &address, Some((token.to_owned(), scopes))).await?;
                    }
                }
                return Ok(client);
            }
            Ok(Err(refusal)) => refusal,
        };
        if again {
            return Err(refusal.trouble);
        }
        if auth == Auth::Token && refusal.device && me.token.is_some() && is_loopback(&target.url) {
            auth = Auth::Device;
        } else if auth == Auth::Device && refusal.code.ends_with("_MISMATCH") {
            // The Gateway no longer knows this computer. Without the old token it can ask again.
            keep(ctx, access, &address, None).await?;
            me.token = None;
            auth = Auth::Nothing;
        } else {
            return Err(refusal.trouble);
        }
        again = true;
    }
}

/// What this computer signs: who it is, what it asks for and the number the Gateway just made up.
fn statement(id: &str, scopes: &[String], at: u64, token: &str, nonce: &str) -> String {
    let family = FAMILY.to_ascii_lowercase();
    format!("v3|{id}|gateway-client|ui|operator|{}|{at}|{token}|{nonce}|{PLATFORM}|{family}", scopes.join(","))
}

impl Client {
    async fn open(socket: Socket, target: &Target, me: &Identity, auth: Auth, access: Access) -> Result<Self, Refusal> {
        let mut client = Client { socket, target: target.clone(), hello: Value::Null, events: VecDeque::new(), next: 0, latency: Duration::ZERO };

        let question = loop {
            let frame = client.read().await?;
            if frame["event"] == "connect.challenge" {
                break frame["payload"].clone();
            }
        };
        let (nonce, at) = (ui::text(&question, "nonce"), question["ts"].as_u64());
        let (false, Some(at)) = (nonce.trim().is_empty(), at) else {
            return Err("The Gateway began the connection in a way Tezbar does not know. Update OpenClaw.".into());
        };
        let device = me.token.as_ref().filter(|_| auth == Auth::Device);
        let scopes = device.map(|(_, scopes)| scopes.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| access.scopes());
        let token = match auth {
            Auth::Token => target.token.as_str(),
            Auth::Device => device.map(|(token, _)| token.as_str()).unwrap_or_default(),
            Auth::Password | Auth::Nothing => "",
        };
        let id = me.id();
        let mut params = json!({
            "minProtocol": 4,
            "maxProtocol": 4,
            "client": {
                "id": "gateway-client",
                "displayName": if access == Access::Maintenance { "Tezbar OpenClaw (Maintenance)" } else { "Tezbar OpenClaw" },
                "version": env!("CARGO_PKG_VERSION"),
                "platform": PLATFORM,
                "deviceFamily": FAMILY,
                "mode": "ui",
                "instanceId": me.instance,
            },
            "role": "operator",
            "scopes": scopes,
            "caps": [],
            "commands": [],
            "permissions": {},
            "device": {
                "id": id,
                "publicKey": URL_SAFE_NO_PAD.encode(me.key.public_key().as_ref()),
                "signature": me.sign(&statement(&id, &scopes, at, token, nonce)),
                "signedAt": at,
                "nonce": nonce,
            },
        });
        match auth {
            Auth::Token => params["auth"] = json!({"token": token}),
            Auth::Device => params["auth"] = json!({"deviceToken": token}),
            Auth::Password => params["auth"] = json!({"password": target.password}),
            Auth::Nothing => {}
        }
        let own = client.write("connect", params).await?;
        let reply = loop {
            let frame = client.read().await?;
            if frame["type"] == "res" && frame["id"] == own.as_str() {
                break frame;
            }
        };
        if reply["ok"] != true {
            return Err(refusal(&reply["error"], target));
        }
        client.hello = reply["payload"].clone();
        if client.hello["type"] != "hello-ok" {
            return Err("The Gateway answered in a way Tezbar does not know. Update OpenClaw.".into());
        }
        Ok(client)
    }

    /// Sends a request and returns its id.
    async fn write(&mut self, method: &str, params: Value) -> Result<String, Trouble> {
        self.next += 1;
        let id = self.next.to_string();
        let frame = json!({"type": "req", "id": id, "method": method, "params": params});
        self.socket.send(Message::text(frame.to_string())).await.map_err(|_| CLOSED)?;
        Ok(id)
    }

    async fn read(&mut self) -> Result<Value, Trouble> {
        loop {
            match self.socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    return serde_json::from_str(text.as_str()).map_err(|_| "The Gateway sent something Tezbar could not read.".into());
                }
                Some(Ok(Message::Close(why))) => {
                    let why = why.map(|frame| hidden(frame.reason.as_str(), &self.target)).filter(|w| !w.is_empty());
                    return Err(why.map_or_else(|| CLOSED.to_owned(), |why| format!("The Gateway closed the connection: {why}")).into());
                }
                Some(Ok(_)) => {}
                Some(Err(WsError::Capacity(_))) => return Err("The Gateway sent more than Tezbar accepts at once.".into()),
                Some(Err(_)) | None => return Err(CLOSED.into()),
            }
        }
    }

    /// Asks for several things at once. Each one can fail by itself; when the connection fails,
    /// everything does.
    pub async fn batch(&mut self, calls: Vec<(&str, Value)>) -> Result<Vec<Result<Value, Trouble>>, Trouble> {
        let mut ids = vec![];
        let mut answers: Vec<Option<Result<Value, Trouble>>> = vec![];
        for (method, params) in calls {
            if self.supports(method) {
                ids.push(self.write(method, params).await?);
                answers.push(None);
            } else {
                ids.push(String::new());
                answers.push(Some(Err(format!("This version of OpenClaw does not offer “{method}”.").into())));
            }
        }
        let wait = async {
            while answers.iter().any(Option::is_none) {
                let frame = self.read().await?;
                if frame["event"] == "chat" {
                    self.events.push_back(frame["payload"].clone());
                } else if let Some(at) = ids.iter().position(|id| frame["type"] == "res" && frame["id"] == id.as_str()) {
                    answers[at] = Some(if frame["ok"] == true { Ok(frame["payload"].clone()) } else { Err(refusal(&frame["error"], &self.target).trouble) });
                }
            }
            Ok::<_, Trouble>(())
        };
        match timeout(REQUEST, wait).await {
            Ok(result) => result?,
            // What did arrive is still useful.
            Err(_) if answers.iter().flatten().any(Result::is_ok) => {}
            Err(_) => return Err("The Gateway did not answer in time.".into()),
        }
        Ok(answers.into_iter().map(|a| a.unwrap_or_else(|| Err("The Gateway did not answer this in time.".into()))).collect())
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, Trouble> {
        self.batch(vec![(method, params)]).await?.pop().unwrap_or_else(|| Err(CLOSED.into()))
    }

    pub fn supports(&self, method: &str) -> bool {
        kit::list(&self.hello["features"]["methods"]).iter().any(|m| m == method)
    }

    pub fn agent(&self) -> &str {
        &self.target.agent
    }

    pub async fn close(mut self) {
        let _ = timeout(Duration::from_secs(1), self.socket.close(None)).await;
    }

    /// The facts about the connection.
    pub fn about(&self) -> Value {
        let snapshot = &self.hello["snapshot"];
        json!({
            "version": ui::clean_line(ui::text(&self.hello["server"], "version"), 100),
            "protocol": self.hello["protocol"].as_u64(),
            "clients": kit::list(&snapshot["presence"]).len(),
            "healthy": snapshot["health"]["ok"] == true,
            "latency": u64::try_from(self.latency.as_millis()).unwrap_or(u64::MAX),
        })
    }

    pub async fn create_session(&mut self, label: &str, agent: &str) -> Result<String, Trouble> {
        let label: String = label.chars().take(100).collect();
        let mut params = json!({"idempotencyKey": unique()?, "agentId": agent});
        if !label.trim().is_empty() {
            params["label"] = json!(label.trim());
        }
        let reply = self.request("sessions.create", params).await?;
        let key = ui::text(&reply, "key");
        if reply["ok"] == false || key.is_empty() {
            return Err("The Gateway did not open a new conversation.".into());
        }
        Ok(key.to_owned())
    }

    /// Sends a message and gives `show` the whole answer whenever it grew. When the caller stops
    /// waiting, the Gateway is told to stop as well.
    pub async fn ask(self, session: &str, agent: &str, message: &str, show: &(dyn Fn(String) -> Result<(), Fault> + Sync)) -> Result<(), Trouble> {
        let run = unique()?;
        let params = json!({"sessionKey": session, "agentId": agent, "message": message, "deliver": false, "idempotencyKey": run});
        let mut open = Open { session: session.to_owned(), run: run.clone(), client: Some(self) };
        let Some(client) = open.client.as_mut() else { return Err(CLOSED.into()) };
        let reply = client.request("chat.send", params).await?;
        if matches!(reply["status"].as_str(), Some("error" | "timeout")) {
            let said = hidden(ui::text(&reply, "error"), &client.target);
            open.finish().await;
            return Err(if said.is_empty() { "The agent could not begin to answer.".into() } else { format!("The agent could not begin to answer: {said}").into() });
        }
        let actual = Some(ui::text(&reply, "runId")).filter(|id| !id.is_empty()).unwrap_or(&run).to_owned();
        open.run = actual.clone();
        let result = timeout(ANSWER, follow(client, &[run, actual], show)).await;
        let ended = match result {
            Ok(result) => result?,
            Err(_) => return Err("The agent did not finish within five minutes.".into()),
        };
        open.finish().await;
        ended
    }
}

/// Follows an answer to its end. The outer error means that the run may still go on.
async fn follow(client: &mut Client, runs: &[String; 2], show: &(dyn Fn(String) -> Result<(), Fault> + Sync)) -> Result<Result<(), Trouble>, Trouble> {
    let mut text = String::new();
    loop {
        let event = match client.events.pop_front() {
            Some(event) => event,
            None => {
                let frame = client.read().await?;
                if frame["event"] != "chat" {
                    continue;
                }
                frame["payload"].clone()
            }
        };
        if !runs.iter().any(|run| event["runId"] == run.as_str()) {
            continue;
        }
        match ui::text(&event, "state") {
            "delta" => {
                if event["replace"] == true {
                    text.clear();
                }
                text.push_str(ui::text(&event, "deltaText"));
                show(text.clone())?;
            }
            "final" => {
                if text.trim().is_empty() {
                    text = words(&event["message"]);
                    if !text.trim().is_empty() {
                        show(text)?;
                        return Ok(Ok(()));
                    }
                    return Ok(Err("The agent finished without a written answer.".into()));
                }
                return Ok(Ok(()));
            }
            state @ ("aborted" | "error") => {
                let said = hidden(ui::text(&event, "errorMessage"), &client.target);
                return Ok(Err(match (said.is_empty(), state) {
                    (false, _) => format!("The agent could not finish: {said}").into(),
                    (true, "aborted") => "The answer was stopped at the Gateway.".into(),
                    _ => "The agent could not finish the answer.".into(),
                }));
            }
            _ => {}
        }
    }
}

/// A run that goes on. Dropping it stops the run at the Gateway.
struct Open {
    session: String,
    run: String,
    client: Option<Client>,
}

impl Open {
    async fn finish(&mut self) {
        if let Some(client) = self.client.take() {
            client.close().await;
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let (Some(mut client), Ok(runtime)) = (self.client.take(), tokio::runtime::Handle::try_current()) else { return };
        let params = json!({"sessionKey": self.session, "runId": self.run});
        runtime.spawn(async move {
            let _ = timeout(Duration::from_secs(3), client.request("chat.abort", params)).await;
            client.close().await;
        });
    }
}

/// The written part of a message.
pub fn words(message: &Value) -> String {
    let content = if message.is_string() { message } else { &message["content"] };
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    let parts = kit::list(content).iter().filter_map(|part| part.as_str().or_else(|| part["text"].as_str()));
    parts.filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{UnparsedPublicKey, ED25519};
    use std::sync::Mutex;

    fn of(preferences: Value, file: Option<Value>) -> Result<Target, String> {
        resolve(&preferences, file.as_ref()).map_err(|t| t.text)
    }

    #[test]
    fn addresses_are_made_equal() {
        let of = |text: &str| parse(text).map(|url| trimmed(&url)).map_err(|t| t.text);
        assert_eq!(of("gateway.example.com").unwrap(), "wss://gateway.example.com");
        assert_eq!(of(" https://a.example/x/?q=1 ").unwrap(), "wss://a.example/x?q=1");
        assert_eq!(of("http://localhost:1/").unwrap(), "ws://localhost:1");
        assert!(of("ftp://a.example").unwrap_err().contains("wss://"));
        assert!(of("wss://user:pass@a.example").unwrap_err().contains("password"));
        assert!(of("wss://").is_err() && of("wss://пример страницы").is_err());
        let target = resolve(&json!({"connectionMode": "tailscale", "endpoint": "a.example/x/?token=1#z"}), None).unwrap();
        assert_eq!((target.web().as_str(), target.shown().as_str()), ("https://a.example/x?token=1#z", "wss://a.example/x"));
    }

    #[test]
    fn credentials_of_the_file_stay_with_their_gateway() {
        let file = json!({"gateway": {
            "auth": {"token": "home", "password": {"source": "env"}},
            "remote": {"url": "wss://far.example/", "token": "far", "password": "${SECRET}"},
        }});
        let local = of(json!({"connectionMode": "local"}), Some(file.clone())).unwrap();
        assert_eq!((local.token.as_str(), local.password.as_str(), local.agent.as_str()), ("home", "", "main"));
        let far = of(json!({"connectionMode": "tailscale", "endpoint": "https://far.example"}), Some(file.clone())).unwrap();
        assert_eq!((far.token.as_str(), far.password.as_str()), ("far", ""));
        let unset = of(json!({"connectionMode": "network", "endpoint": ""}), Some(file.clone())).unwrap();
        assert_eq!((unset.address().as_str(), unset.token.as_str()), ("wss://far.example", "far"));
        let other = of(json!({"connectionMode": "tailscale", "endpoint": "other.example"}), Some(file.clone())).unwrap();
        assert_eq!(other.token, "");
        let own = of(json!({"connectionMode": "local", "token": " mine ", "agentId": "работа"}), Some(file)).unwrap();
        assert_eq!((own.token.as_str(), own.agent.as_str()), ("mine", "работа"));
    }

    #[test]
    fn unsafe_or_missing_places_are_explained() {
        let remote = |url: &str| Some(json!({"gateway": {"mode": "remote", "remote": {"url": url}}}));
        assert!(of(json!({}), None).unwrap_err().contains("Choose"));
        assert!(of(json!({"connectionMode": "config"}), None).unwrap_err().contains("openclaw.json"));
        assert!(of(json!({"connectionMode": "config"}), remote("ws://far.example")).unwrap_err().contains("wss://"));
        assert!(of(json!({"connectionMode": "config"}), remote("")).unwrap_err().contains("no gateway.remote.url"));
        assert!(of(json!({"connectionMode": "config"}), remote("ws://localhost:1")).is_ok());
        assert_eq!(of(json!({"connectionMode": "config"}), Some(json!({"gateway": {}}))).unwrap().address(), LOOPBACK);
        assert!(of(json!({"connectionMode": "network"}), None).unwrap_err().contains("Enter the Gateway URL"));
        assert!(of(json!({"connectionMode": "network", "endpoint": "ws://10.0.0.2"}), None).unwrap_err().contains("secure"));
        assert!(of(json!({"connectionMode": "network", "endpoint": "wss://[::1]:3"}), None).unwrap_err().contains("other computer"));
        let service = json!({"connectionMode": "cloudflare", "endpoint": "a.example", "cloudflareAuthMode": "service-token", "cloudflareAccessClientId": "id"});
        assert!(of(service, None).unwrap_err().contains("both"));
    }

    #[test]
    fn only_a_current_pass_counts() {
        let token = |end: Value| format!("a.{}.c", URL_SAFE_NO_PAD.encode(json!({"exp": end}).to_string()));
        let output = format!("Successfully fetched your token:\n\n{}\n", token(json!(1000)));
        assert_eq!(pass(&output, 900), Some(token(json!(1000))));
        assert_eq!(pass(&output, 980), None);
        assert_eq!(pass("see https://a.example.com/x and a.b.c", 0), None);
        assert_eq!(pass(&token(json!("soon")), 0), None);
    }

    #[test]
    fn a_request_id_never_becomes_part_of_a_command() {
        let target = resolve(&json!({"connectionMode": "local", "token": "s3cret"}), None).unwrap();
        let of = |id: &str| refusal(&json!({"message": "no", "details": {"code": "PAIRING_REQUIRED", "requestId": id}}), &target).trouble.way;
        assert_eq!(of("req-1_A"), Way::Approve("req-1_A".into()));
        for bad in ["", "a; rm -rf /", "$(x)", "--all", "a\nb", "запрос"] {
            assert_eq!(of(bad), Way::Retry, "{bad}");
        }
        let said = refusal(&json!({"message": "bad s3cret here"}), &target).trouble.text;
        assert!(said.contains("[hidden]") && !said.contains("s3cret"), "{said}");
    }

    #[test]
    fn messages_have_many_shapes() {
        assert_eq!(words(&json!("Привет")), "Привет");
        assert_eq!(words(&json!({"content": "a"})), "a");
        assert_eq!(words(&json!({"content": [{"type": "text", "text": "a"}, {"type": "image"}, "b"]})), "a\nb");
        assert_eq!(words(&json!({"content": 5})) + &words(&Value::Null), "");
    }

    type Server = WebSocketStream<tokio::io::DuplexStream>;

    async fn receive(server: &mut Server) -> Value {
        loop {
            match server.next().await {
                Some(Ok(Message::Text(text))) => return serde_json::from_str(text.as_str()).unwrap(),
                Some(Ok(_)) => {}
                _ => return Value::Null,
            }
        }
    }

    async fn tell(server: &mut Server, value: Value) {
        let _ = server.send(Message::text(value.to_string())).await;
    }

    /// A Gateway that checks the signature, then says hello.
    async fn welcome(pipe: tokio::io::DuplexStream, token: &str) -> Server {
        let mut server = WebSocketStream::from_raw_socket(pipe, Role::Server, None).await;
        tell(&mut server, json!({"type": "event", "event": "connect.challenge", "payload": {"nonce": "n-1", "ts": 1700}})).await;
        let hello = receive(&mut server).await;
        let (params, device) = (&hello["params"], &hello["params"]["device"]);
        assert_eq!((&hello["method"], &params["auth"]["token"], &device["nonce"]), (&json!("connect"), &json!(token), &json!("n-1")));
        let key = URL_SAFE_NO_PAD.decode(device["publicKey"].as_str().unwrap()).unwrap();
        assert_eq!(device["id"], hex(&Sha256::digest(&key)));
        let signed = format!("v3|{}|gateway-client|ui|operator|operator.read,operator.write|1700|{token}|n-1|{PLATFORM}|{}", device["id"].as_str().unwrap(), FAMILY.to_lowercase());
        let signature = URL_SAFE_NO_PAD.decode(device["signature"].as_str().unwrap()).unwrap();
        UnparsedPublicKey::new(&ED25519, key).verify(signed.as_bytes(), &signature).unwrap();
        let payload = json!({"type": "hello-ok", "protocol": 4, "server": {"version": "9"}, "features": {"methods": ["chat.send", "chat.abort", "agents.list"]}, "snapshot": {"presence": [1, 2], "health": {"ok": true}}});
        tell(&mut server, json!({"type": "res", "id": hello["id"], "ok": true, "payload": payload})).await;
        server
    }

    async fn pair() -> (Client, Server) {
        let (near, far) = tokio::io::duplex(1 << 16);
        let target = resolve(&json!({"connectionMode": "local", "token": "s3cret"}), None).unwrap();
        let me = Identity::new(&[7; 32], "i").unwrap();
        let near = WebSocketStream::from_raw_socket(Box::new(near) as Box<dyn Pipe>, Role::Client, None).await;
        let (client, server) = tokio::join!(Client::open(near, &target, &me, Auth::Token, Access::Normal), welcome(far, "s3cret"));
        (client.map_err(|r| r.trouble).unwrap(), server)
    }

    #[tokio::test]
    async fn an_answer_grows_and_ends() {
        let (client, mut server) = pair().await;
        assert_eq!(client.about(), json!({"version": "9", "protocol": 4, "clients": 2, "healthy": true, "latency": 0}));
        let gateway = tokio::spawn(async move {
            let sent = receive(&mut server).await;
            assert_eq!((&sent["method"], &sent["params"]["message"], &sent["params"]["deliver"]), (&json!("chat.send"), &json!("Привет"), &json!(false)));
            let event = |run: &str, more: Value| {
                let mut payload = json!({"runId": run, "sessionKey": "s", "seq": 1});
                payload.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
                json!({"type": "event", "event": "chat", "payload": payload})
            };
            // One event is faster than the confirmation, which names another run.
            tell(&mut server, event("r2", json!({"state": "delta", "deltaText": "При"}))).await;
            tell(&mut server, json!({"type": "res", "id": sent["id"], "ok": true, "payload": {"runId": "r2", "status": "started"}})).await;
            tell(&mut server, event("other", json!({"state": "delta", "deltaText": "wrong"}))).await;
            tell(&mut server, event("r2", json!({"state": "delta", "deltaText": "вет 👋"}))).await;
            tell(&mut server, event("r2", json!({"state": "delta", "deltaText": "New", "replace": true}))).await;
            tell(&mut server, event("r2", json!({"state": "final", "message": {"content": "ignored"}}))).await;
            assert_eq!(receive(&mut server).await, Value::Null);
        });
        let seen = Mutex::new(vec![]);
        client.ask("s", "main", "Привет", &|text| { seen.lock().unwrap().push(text); Ok(()) }).await.unwrap();
        assert_eq!(*seen.lock().unwrap(), ["При", "Привет 👋", "New"]);
        gateway.await.unwrap();
    }

    #[tokio::test]
    async fn giving_up_stops_the_run_at_the_gateway() {
        let (client, mut server) = pair().await;
        let waiting = tokio::spawn(async move { client.ask("s", "main", "x", &|_| Ok(())).await });
        let sent = receive(&mut server).await;
        tell(&mut server, json!({"type": "res", "id": sent["id"], "ok": true, "payload": {"status": "started"}})).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        waiting.abort();
        let stop = receive(&mut server).await;
        assert_eq!((&stop["method"], &stop["params"]["runId"]), (&json!("chat.abort"), &sent["params"]["idempotencyKey"]));
    }

    #[tokio::test]
    async fn one_refused_request_does_not_spoil_the_others() {
        let (mut client, mut server) = pair().await;
        let gateway = tokio::spawn(async move {
            let (first, second) = (receive(&mut server).await, receive(&mut server).await);
            tell(&mut server, json!({"type": "res", "id": second["id"], "ok": true, "payload": {"n": 2}})).await;
            tell(&mut server, json!({"type": "res", "id": first["id"], "ok": false, "error": {"message": "broken"}})).await;
            server
        });
        let answers = client.batch(vec![("agents.list", json!({})), ("tasks.list", json!({})), ("chat.abort", json!({}))]).await.unwrap();
        assert!(answers[0].as_ref().unwrap_err().text.contains("broken"));
        assert!(answers[1].as_ref().unwrap_err().text.contains("tasks.list"));
        assert_eq!(answers[2].as_ref().unwrap()["n"], 2);
        drop(gateway.await.unwrap());
        assert_eq!(client.request("agents.list", json!({})).await.unwrap_err().text, CLOSED);
    }
}
