//! The connection to one Sourcegraph server, also through a Unix socket.
use crate::kit;
use reqwest::{header::HeaderValue, redirect, Client, Method, Response};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{Mutex, PoisonError},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

pub const PUBLIC: &str = "https://sourcegraph.com";
const LARGEST: usize = 8 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The server does not accept the token, or wants one.
    Token,
    Other(String),
}

impl From<String> for Fault {
    fn from(text: String) -> Self {
        Fault::Other(text)
    }
}

impl From<&str> for Fault {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl Fault {
    pub fn text(self) -> String {
        match self {
            Fault::Token => "Sourcegraph did not accept your access token. Check it in the extension settings.".into(),
            Fault::Other(text) => text,
        }
    }
}

#[derive(Clone)]
pub struct Source {
    /// The address without a slash at the end.
    pub instance: String,
    /// The search context every new search starts with.
    pub context: String,
    token: String,
    socket: Option<PathBuf>,
    /// Stands for a person without an account on Sourcegraph.com.
    visitor: String,
}

/// The path of a Unix socket out of the setting.
fn socket(setting: &str) -> Result<Option<PathBuf>, String> {
    let setting = setting.trim();
    if setting.is_empty() {
        return Ok(None);
    }
    if setting.starts_with("http://") || setting.starts_with("https://") {
        return Err("The connection proxy has to be a Unix socket. Web proxies are not supported.".into());
    }
    if !cfg!(unix) {
        return Err("Unix sockets work only on a Mac. Clear the connection proxy in the extension settings.".into());
    }
    let path = kit::expand(setting.strip_prefix("unix://").unwrap_or(setting));
    if !path.is_absolute() {
        return Err("The connection proxy needs the full path of a Unix socket.".into());
    }
    Ok(Some(path))
}

/// The address of a server as typed: a missing scheme becomes `https://`.
fn address(typed: &str) -> Option<String> {
    let typed = typed.trim();
    let full = if typed.contains("://") { typed.to_owned() } else { format!("https://{typed}") };
    let safe = web::safe_link(&full)?;
    let url = Url::parse(&safe).ok()?;
    (url.query().is_none() && url.fragment().is_none()).then(|| safe.trim_end_matches('/').to_owned())
}

impl Source {
    pub fn new(preferences: &Value, public: bool) -> Result<Self, String> {
        let text = |name: &str| ui::text(preferences, name).trim().to_owned();
        if public {
            return Ok(Self { instance: PUBLIC.into(), context: text("cloudDefaultContext"), token: text("cloudToken"), socket: None, visitor: String::new() });
        }
        let instance = address(&text("customInstance")).ok_or("Enter the address of your Sourcegraph server in the extension settings, for example https://example.sourcegraph.app.")?;
        let socket = socket(&text("customInstanceProxy"))?;
        Ok(Self { instance, context: text("customInstanceDefaultContext"), token: text("customInstanceToken"), socket, visitor: String::new() })
    }

    pub fn signed_in(&self) -> bool {
        !self.token.is_empty()
    }

    pub fn is_public(&self) -> bool {
        self.instance == PUBLIC
    }

    /// The host, which is how the server is named on screen.
    pub fn name(&self) -> String {
        Url::parse(&self.instance).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default()
    }

    /// A page of the server. Links to other sites stay as they are.
    pub fn link(&self, path: &str) -> String {
        if path.starts_with("https://") || path.starts_with("http://") {
            return path.to_owned();
        }
        format!("{}/{}", self.instance, path.trim_start_matches('/'))
    }

    /// Without an account the public server tells people apart by a random id.
    pub async fn with_visitor(mut self, ctx: &ExtensionContext) -> Result<Self, String> {
        if self.is_public() && !self.signed_in() {
            let fresh = random_id()?;
            let store = sdk::update_store(ctx, "visitor", move |store| {
                if store["id"].as_str().is_none() {
                    store["id"] = json!(fresh);
                }
                Ok(())
            });
            self.visitor = ui::text(&store.await?, "id").to_owned();
        }
        Ok(self)
    }

    /// Sends a request and returns once the answer begins.
    pub async fn send(&self, method: Method, path: &str, body: Option<&Value>, wait: Duration) -> Result<Response, Fault> {
        let url = Url::parse(&self.link(path)).map_err(|_| "The address of the Sourcegraph server is not valid.")?;
        let mut request = self.client()?.request(method, route(url)).timeout(wait).header("X-Requested-With", "Tezbar-Extension/0.1");
        if self.signed_in() {
            let mut value = HeaderValue::from_str(&format!("token {}", self.token)).map_err(|_| Fault::Token)?;
            value.set_sensitive(true);
            request = request.header("Authorization", value);
        } else if !self.visitor.is_empty() {
            request = request.header("X-Sourcegraph-Actor-Anonymous-UID", &self.visitor);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(|error| {
            if error.is_timeout() {
                Fault::from(format!("{} took too long to answer. Try again.", self.name()))
            } else {
                Fault::from(format!("Could not reach {}. Check your connection and the address in the extension settings.", self.name()))
            }
        })?;
        match response.status().as_u16() {
            200..=299 => Ok(response),
            401 | 403 => Err(Fault::Token),
            404 => Err("The Sourcegraph server does not have this, or does not offer this feature.".into()),
            429 => Err("Sourcegraph is limiting requests. Try again in a moment.".into()),
            status @ 500..=599 => Err(format!("The Sourcegraph server is having problems (HTTP {status}). Try again later.").into()),
            300..=399 => Err("The Sourcegraph server sent Tezbar to another address. Check the address in the extension settings.".into()),
            status => Err(format!("The Sourcegraph server refused the request (HTTP {status}).").into()),
        }
    }

    async fn bytes(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Vec<u8>, Fault> {
        let mut response = self.send(method, path, body, WAIT).await?;
        let mut bytes = vec![];
        while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while the answer arrived.")? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > LARGEST {
                return Err("The answer of the Sourcegraph server is too large.".into());
            }
        }
        Ok(bytes)
    }

    pub async fn json(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Value, Fault> {
        let bytes = self.bytes(method, path, body).await?;
        serde_json::from_slice(&bytes).map_err(|_| "The Sourcegraph server sent something Tezbar cannot read.".into())
    }

    /// For answers without content.
    pub async fn order(&self, method: Method, path: &str) -> Result<(), Fault> {
        self.bytes(method, path, None).await.map(|_| ())
    }

    pub async fn text(&self, path: &str) -> Result<String, Fault> {
        Ok(String::from_utf8_lossy(&self.bytes(Method::GET, path, None).await?).into_owned())
    }

    pub async fn graphql(&self, query: &str, variables: Value) -> Result<Value, Fault> {
        let body = json!({"query": query, "variables": variables});
        let mut reply = self.json(Method::POST, "/.api/graphql", Some(&body)).await?;
        if let Some(error) = kit::list(&reply["errors"]).first() {
            let reason = kit::clip(&ui::clean_line(ui::text(error, "message"), 1000), 300);
            return Err(format!("Sourcegraph: {}", if reason.is_empty() { "the request failed" } else { &reason }).into());
        }
        match reply["data"].take() {
            Value::Null => Err("The Sourcegraph server sent an empty answer.".into()),
            data => Ok(data),
        }
    }

    fn client(&self) -> Result<Client, Fault> {
        type Known = Vec<(Option<PathBuf>, Client)>;
        static CLIENTS: Mutex<Known> = Mutex::new(vec![]);
        let mut clients = CLIENTS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, client)) = clients.iter().find(|(socket, _)| *socket == self.socket) {
            return Ok(client.clone());
        }
        let builder = Client::builder()
            // A redirect must never carry the token to another host.
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .user_agent("Tezbar-Extension/0.1");
        #[cfg(unix)]
        let builder = match &self.socket {
            Some(path) => builder.unix_socket(path.clone()),
            None => builder,
        };
        let client = builder.build().map_err(|_| "Could not start the HTTP client.")?;
        clients.push((self.socket.clone(), client.clone()));
        Ok(client)
    }
}

/// A random id in the form of a version 4 UUID.
fn random_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "The system has no random numbers")?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

/// Tests only: the same rerouting as `web::Request`.
#[cfg(feature = "fixture-network")]
fn route(url: Url) -> Url {
    let origin = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").unwrap_or_default();
    match Url::parse(&origin) {
        Ok(mut routed) if routed.scheme() == "http" && routed.host_str() == Some("127.0.0.1") => {
            routed.set_path(&format!("/{}{}", url.host_str().unwrap_or_default(), url.path()));
            routed.set_query(url.query());
            routed
        }
        _ => url,
    }
}

#[cfg(not(feature = "fixture-network"))]
fn route(url: Url) -> Url {
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_completed_and_checked() {
        assert_eq!(address(" https://code.example.com/ ").as_deref(), Some("https://code.example.com"));
        assert_eq!(address("code.example.com/base").as_deref(), Some("https://code.example.com/base"));
        assert_eq!(address("http://localhost:3080").as_deref(), Some("http://localhost:3080"));
        for bad in ["", "https://", "ftp://a.example", "https://user:pass@a.example", "https://a.example/?q=1", "два слова"] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn web_proxies_are_refused() {
        assert_eq!(socket("  "), Ok(None));
        assert!(socket("http://127.0.0.1:8080").unwrap_err().contains("Unix socket"));
        #[cfg(unix)]
        {
            assert_eq!(socket("unix:///tmp/a.sock"), Ok(Some("/tmp/a.sock".into())));
            assert!(socket("a.sock").is_err());
        }
        #[cfg(windows)]
        assert!(socket("/tmp/a.sock").unwrap_err().contains("Mac"));
    }

    #[test]
    fn links_stay_on_the_server_unless_they_are_complete() {
        let source = Source::new(&json!({"customInstance": "https://a.example/"}), false).unwrap();
        assert_eq!((source.link("/x?y=1"), source.link("x")), ("https://a.example/x?y=1".into(), "https://a.example/x".into()));
        assert_eq!(source.link("https://b.example/z"), "https://b.example/z");
        assert_eq!((source.name(), source.signed_in(), source.is_public()), ("a.example".into(), false, false));
        assert!(Source::new(&json!({}), false).is_err());
    }

    #[test]
    fn visitors_get_a_proper_uuid() {
        let id = random_id().unwrap();
        assert_eq!((id.len(), &id[14..15]), (36, "4"));
        assert_ne!(id, random_id().unwrap());
    }
}
