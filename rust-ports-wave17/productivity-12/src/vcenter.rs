//! The REST interface of a vCenter server, as far as this extension needs it.
use crate::kit::{self, text, Fault};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{redirect, Method};
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{ui, web::{Reply, Request}};
use url::Url;

const LIMIT: usize = 16 * 1024 * 1024;
const SECONDS: u64 = 20;

/// One sign-in per server and password. It lives as long as this process and is never written down.
type Session = Arc<tokio::sync::Mutex<Option<String>>>;

fn session(server: &Server) -> Session {
    static SESSIONS: OnceLock<Mutex<HashMap<u64, Session>>> = OnceLock::new();
    let mut hasher = DefaultHasher::new();
    (&server.host, &server.user, &server.password).hash(&mut hasher);
    let mut all = SESSIONS.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    all.entry(hasher.finish()).or_default().clone()
}

pub struct Server {
    pub name: String,
    pub host: String,
    pub user: String,
    pub password: String,
}

/// `vcenter.example.com`, with a port when needed. An address somebody pasted is accepted too.
pub fn host(entered: &str) -> Option<String> {
    let entered = entered.trim();
    let bare = entered.strip_prefix("https://").unwrap_or(entered);
    let bare = bare.strip_suffix('/').unwrap_or(bare);
    if bare.is_empty() || bare.contains(['/', '\\', '?', '#', '@', ' ']) || bare.len() > 300 {
        return None;
    }
    let url = Url::parse(&format!("https://{bare}")).ok()?;
    let host = url.host_str()?;
    Some(url.port().map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")))
}

/// What can be done with the power of a machine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Order {
    Start,
    Stop,
    Suspend,
    Reset,
    Restart,
    ShutDown,
}

impl Order {
    /// Word in the route, path below the machine.
    const ALL: [(Self, &'static str, &'static str); 6] = [
        (Self::Start, "start", "power?action=start"),
        (Self::Stop, "stop", "power?action=stop"),
        (Self::Suspend, "suspend", "power?action=suspend"),
        (Self::Reset, "reset", "power?action=reset"),
        (Self::Restart, "guest-reboot", "guest/power?action=reboot"),
        (Self::ShutDown, "guest-shutdown", "guest/power?action=shutdown"),
    ];

    pub fn word(self) -> &'static str {
        Self::ALL.iter().find(|(order, ..)| *order == self).map_or("", |(_, word, _)| word)
    }

    pub fn named(word: &str) -> Option<Self> {
        Self::ALL.iter().find(|(_, known, _)| *known == word).map(|(order, ..)| *order)
    }

    fn path(self) -> &'static str {
        Self::ALL.iter().find(|(order, ..)| *order == self).map_or("", |(.., path)| path)
    }
}

/// Ids of networks and storage policies with their names, for one server.
pub fn names(rows: &[Value], id: &str) -> Value {
    let pair = |row: &Value| Some((row[id].as_str()?.to_owned(), json!(ui::clean_line(text(row, "name"), 200))));
    Value::Object(rows.iter().filter_map(pair).collect::<Map<_, _>>())
}

#[derive(Clone)]
pub struct Client {
    server: Arc<Server>,
    checked: bool,
    session: Session,
}

impl Client {
    /// With `checked` off, every certificate is accepted, but only by requests to this server.
    pub fn new(server: Server, checked: bool) -> Self {
        Self { session: session(&server), server: Arc::new(server), checked }
    }

    fn trouble(&self, error: &str) -> Fault {
        let Server { name, host, .. } = &*self.server;
        if error.contains("large") || error.contains("invalid") {
            return Fault::titled("Unreadable Answer", format!("“{name}” sent an answer that is too large or damaged."));
        }
        let hint = if self.checked {
            " If its certificate is one this computer does not trust, add that certificate to the system, or turn the check off in the settings."
        } else {
            ""
        };
        Fault { settings: self.checked, ..Fault::titled("Server Not Reached", format!("“{name}” ({host}) did not answer. Check the address and your network.{hint}")) }
    }

    async fn send(&self, method: &Method, path: &str, header: (&str, String), body: Option<&Value>) -> Result<Reply, Fault> {
        let url = format!("https://{}/api/{path}", self.server.host);
        // A language of `*` would be stored with the session and break the console later.
        let request = match body {
            Some(body) => Request::post(url, body.clone()),
            None => Request::new(method.clone(), url),
        };
        let mut request = request.header(header.0, header.1).header("Accept-Language", "en-US").limit(LIMIT).timeout(SECONDS);
        if *method == Method::POST && body.is_none() {
            request = request.header("Content-Length", "0");
        }
        // Test builds have no certificates; they always take the normal way.
        let reply = if self.checked || cfg!(feature = "fixture-network") { request.send().await } else { unchecked(request).await };
        reply.map_err(|error| self.trouble(&error))
    }

    /// The session, or a new one in place of the `refused` one.
    async fn token(&self, refused: Option<&str>) -> Result<String, Fault> {
        let mut current = self.session.lock().await;
        if let Some(token) = current.as_ref().filter(|token| Some(token.as_str()) != refused) {
            return Ok(token.clone());
        }
        *current = None;
        let Server { name, user, password, .. } = &*self.server;
        let basic = format!("Basic {}", STANDARD.encode(format!("{user}:{password}")));
        let reply = self.send(&Method::POST, "session", ("Authorization", basic), None).await?;
        if reply.status == 401 {
            return Err(Fault::titled("Sign-In Failed", format!("“{name}” did not accept the user name or the password.")));
        }
        let answer = self.judge(reply)?;
        let token = answer.as_str().filter(|token| !token.is_empty() && token.chars().all(|c| c.is_ascii_graphic()));
        let token = token.ok_or_else(|| Fault::titled("No vCenter Server", format!("“{name}” answered, but not like a vCenter server of version 7 or later.")))?;
        *current = Some(token.to_owned());
        Ok(token.to_owned())
    }

    /// The JSON of a good answer. For a bad one, vCenter's own explanation is the best message.
    fn judge(&self, reply: Reply) -> Result<Value, Fault> {
        let name = format!("“{}”", self.server.name);
        let said = if reply.ok() { String::new() } else { explanation(&reply.json().unwrap_or_default()) };
        kit::judge(reply, &name).map_err(|fault| if said.is_empty() { fault } else { Fault::titled(&fault.title, format!("{name}: {said}")) })
    }

    /// One request. Only when the server refused the session is it sent again, with a new one.
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let token = self.token(None).await?;
        let header = "vmware-api-session-id";
        let mut reply = self.send(&method, path, (header, token.clone()), body.as_ref()).await;
        if reply.as_ref().is_ok_and(|reply| reply.status == 401) {
            let token = self.token(Some(&token)).await?;
            reply = self.send(&method, path, (header, token), body.as_ref()).await;
        }
        match reply {
            Ok(reply) => self.judge(reply),
            Err(fault) if method == Method::GET => Err(fault),
            Err(_) => Err(Fault::titled("No Answer", kit::unsure(format!("“{}” did not confirm this.", self.server.name)))),
        }
    }

    /// Everything of one kind: `vm`, `host`, `network`, `datastore` or `storage/policies`.
    pub async fn list(&self, kind: &str) -> Result<Vec<Value>, Fault> {
        match self.call(Method::GET, &format!("vcenter/{kind}"), None).await? {
            Value::Array(rows) => Ok(rows),
            _ => Err(self.trouble("invalid")),
        }
    }

    /// The parts of a machine that the details show. Only the first part is needed; the others are
    /// missing for a machine without VMware Tools or an account that may not read policies.
    pub async fn machine(&self, id: &str) -> Result<[Value; 4], Fault> {
        let base = format!("vcenter/vm/{}", sdk::encode_component(id));
        let (faces, policy, compliance) = (format!("{base}/guest/networking/interfaces"), format!("{base}/storage/policy"), format!("{base}/storage/policy/compliance"));
        let (info, faces, policy, compliance) = tokio::join!(
            self.call(Method::GET, &base, None),
            self.call(Method::GET, &faces, None),
            self.call(Method::GET, &policy, None),
            self.call(Method::GET, &compliance, None),
        );
        Ok([info?, faces.unwrap_or_default(), policy.unwrap_or_default(), compliance.unwrap_or_default()])
    }

    pub async fn power(&self, id: &str, order: Order) -> Result<(), Fault> {
        let path = format!("vcenter/vm/{}/{}", sdk::encode_component(id), order.path());
        self.call(Method::POST, &path, None).await.map(|_| ())
    }

    /// An address for VMware Remote Console. With a ticket, the console opens without a sign-in.
    pub async fn console(&self, id: &str) -> String {
        let path = format!("vcenter/vm/{}/console/tickets", sdk::encode_component(id));
        let answer = self.call(Method::POST, &path, Some(json!({"type": "VMRC"}))).await.unwrap_or_default();
        let ticket = text(&answer, "ticket");
        if ticket.starts_with("vmrc://") && ticket.len() < 4096 && ticket.chars().all(|c| c.is_ascii_graphic()) {
            return ticket.to_owned();
        }
        format!("vmrc://{}/?moid={}", self.server.host, sdk::encode_component(id))
    }
}

/// The sentences of a vCenter error.
fn explanation(body: &Value) -> String {
    let said: Vec<&str> = kit::array(&body["messages"]).iter().map(|part| text(part, "default_message")).filter(|part| !part.is_empty()).take(3).collect();
    ui::clean_line(&said.join(" "), 400)
}

/// Sends a request without looking at the certificate. The user chose this for their own servers;
/// it still needs https and follows no redirect.
async fn unchecked(request: Request) -> Result<Reply, String> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        let builder = reqwest::Client::builder().danger_accept_invalid_certs(true).redirect(redirect::Policy::none());
        builder.connect_timeout(Duration::from_secs(5)).https_only(true).user_agent("Tezbar-Extension/0.1").build().ok()
    });
    let mut builder = client.as_ref().ok_or("Could not start the HTTP client")?.request(request.method, &request.url).timeout(request.timeout);
    for (name, value) in &request.headers {
        builder = builder.header(name, value);
    }
    if let tezbar_port_kit::web::Body::Json(body) = &request.body {
        builder = builder.json(body);
    }
    let mut response = builder.send().await.map_err(|_| "Could not reach the service")?;
    let (status, headers) = (response.status().as_u16(), response.headers().clone());
    let mut body = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped")? {
        if body.len() + chunk.len() > request.limit {
            return Err("The service response is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Reply { status, headers, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_a_name_and_maybe_a_port() {
        for (entered, kept) in [(" vc.example.com ", "vc.example.com"), ("https://VC.example.com/", "vc.example.com"), ("10.0.0.5:8443", "10.0.0.5:8443"), ("[::1]", "[::1]")] {
            assert_eq!(host(entered).as_deref(), Some(kept));
        }
        for bad in ["", "http://vc", "vc/ui", "admin@vc", "admin:pw@vc", "vc?x", "a b", "vc:99999", "vc#x"] {
            assert_eq!(host(bad), None, "{bad}");
        }
    }

    #[test]
    fn orders_survive_the_route() {
        for (order, word, path) in Order::ALL {
            assert_eq!((Order::named(word), order.word(), order.path()), (Some(order), word, path));
        }
        assert_eq!(Order::named("delete"), None);
    }

    #[test]
    fn errors_use_the_words_of_the_server() {
        let body = json!({"error_type": "X", "messages": [{"default_message": "Нет\nправ."}, {"id": "a"}, {"default_message": "Ask."}]});
        assert_eq!(explanation(&body), "Нет прав. Ask.");
        assert_eq!(explanation(&json!("x")), "");
        assert_eq!(names(&[json!({"network": "n-1", "name": "LAN"}), json!({"name": "x"})], "network"), json!({"n-1": "LAN"}));
    }
}
