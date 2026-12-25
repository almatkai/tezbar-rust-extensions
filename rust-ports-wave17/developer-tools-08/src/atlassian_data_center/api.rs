//! Calls to the two servers named in the settings.
//!
//! The token goes to the configured address only: redirects are not followed, paths from an answer
//! are appended to that address, and certificates are checked. A change is sent once.
use crate::kit::{self, array, text, Fault};
use serde_json::Value;
use tezbar_port_kit::ui;
use tezbar_port_kit::web::{Body, Reply, Request};
use url::Url;

pub type Query<'a> = &'a [(&'a str, String)];

/// Why a call failed, with the HTTP status if there was one.
pub struct Trouble {
    pub status: u16,
    pub fault: Fault,
}

impl From<Trouble> for Fault {
    fn from(trouble: Trouble) -> Self {
        trouble.fault
    }
}

#[derive(Clone)]
pub struct Site {
    product: &'static str,
    pub base: String,
    token: String,
}

/// Scheme, host and path of the address the user typed, without a slash at the end.
fn address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let raw = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let url = Url::parse(&raw).ok()?;
    let plain = url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none();
    (plain && matches!(url.scheme(), "https" | "http") && url.host_str().is_some()).then(|| url.as_str().trim_end_matches('/').to_owned())
}

/// What the server says about a failure.
fn details(body: &Value) -> String {
    let listed: Vec<&str> = array(&body["errorMessages"]).iter().filter_map(Value::as_str).collect();
    let fields = body["errors"].as_object().into_iter().flatten().filter_map(|(_, why)| why.as_str());
    let all: Vec<&str> = listed.into_iter().chain(fields).filter(|why| !why.is_empty()).collect();
    let said = if all.is_empty() { body["message"].as_str().or(body["error"].as_str()).or(body["error"]["message"].as_str()).unwrap_or_default().to_owned() } else { all.join("; ") };
    ui::clean_line(&said, 400)
}

fn kind(reply: &Reply) -> &str {
    reply.header("content-type").unwrap_or_default()
}

impl Site {
    pub fn jira(payload: &Value) -> Result<Self, Fault> {
        Self::new("Jira", &kit::pref(payload, "jiraBaseUrl"), kit::pref(payload, "jiraPAT"))
    }

    pub fn confluence(payload: &Value) -> Result<Self, Fault> {
        Self::new("Confluence", &kit::pref(payload, "confluenceBaseUrl"), kit::pref(payload, "confluencePAT"))
    }

    fn new(product: &'static str, base: &str, token: String) -> Result<Self, Fault> {
        let title = format!("Set Up {product}");
        if base.is_empty() || token.is_empty() {
            let message = format!("Enter the address of your {product} server and a personal access token in the extension settings. In {product}, a token is made under Profile, Personal Access Tokens.");
            return Err(Fault::setup(&title, message));
        }
        let base = address(base).ok_or_else(|| Fault::setup(&title, format!("The address of your {product} server in the extension settings is not a web address. It looks like https://{}.example.com", product.to_lowercase())))?;
        if token.len() > 4096 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Fault::setup(&title, format!("The {product} token in the extension settings has spaces or characters that cannot be part of a token. Paste it again.")));
        }
        Ok(Self { product, base, token })
    }

    /// The address of a page on this server, or nothing if `path` is not a path.
    pub fn link(&self, path: &str) -> String {
        if path.starts_with('/') { format!("{}{path}", self.base) } else { String::new() }
    }

    fn request(&self, method: reqwest::Method, path: &str, query: Query<'_>, accept: &str) -> Request {
        let mut url = format!("{}{path}", self.base);
        if !query.is_empty() {
            let pairs = query.iter().map(|(name, value)| (*name, value.as_str()));
            url.push('?');
            url.push_str(&url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish());
        }
        let request = Request::new(method, url).bearer(&self.token).header("Accept", accept).timeout(30).limit(12 * 1024 * 1024);
        if self.base.starts_with("http://") { request.allow_http() } else { request }
    }

    fn trouble(&self, reply: &Reply) -> Trouble {
        let (product, status) = (self.product, reply.status);
        let said = if kind(reply).contains("json") { details(&reply.json().unwrap_or_default()).replace(&self.token, "•••") } else { String::new() };
        let fault = |title: &str, message: String| Fault::titled(title, if said.is_empty() { message } else { format!("{message} {product} says: {said}") });
        let settings = |title: &str, message: String| Fault { settings: true, ..fault(title, message) };
        let fault = match status {
            300..=399 => settings(&format!("{product} Has Moved"), format!("The server answered with a redirect. The token is sent to the address in the settings only, so enter the final address of {product} there.")),
            400 => fault("Request Not Accepted", "Check what you typed; a query may have a mistake (HTTP 400).".into()),
            401 => settings("Token Not Accepted", format!("{product} did not accept the personal access token. It may have expired (HTTP 401).")),
            403 => fault("Access Denied", format!("Your {product} account may not do this. Ask the administrator of the server (HTTP 403).")),
            404 => fault("Not Found", format!("{product} does not have this item or function (HTTP 404). If nothing works, check the address in the settings.")),
            429 => fault("Too Many Requests", format!("{product} asks to wait a moment before the next try (HTTP 429).")),
            500..=599 => fault("Server Problem", format!("{product} has a problem at the moment. Try again later (HTTP {status}).")),
            _ => fault("Request Failed", format!("{product} answered with HTTP {status}.")),
        };
        Trouble { status, fault }
    }

    /// A web page instead of data: a login page, or a server that does not know the function.
    fn page(&self) -> Trouble {
        let message = format!("The server answered with a web page instead of data. The address of {} in the settings may be wrong, or the server does not have this function.", self.product);
        Trouble { status: 404, fault: Fault::setup("Unexpected Answer", message) }
    }

    pub async fn get(&self, path: &str, query: Query<'_>) -> Result<Value, Trouble> {
        let sent = self.request(reqwest::Method::GET, path, query, "application/json").send().await;
        self.read(sent)
    }

    fn read(&self, sent: Result<Reply, String>) -> Result<Value, Trouble> {
        let unclear = |message: String| Trouble { status: 0, fault: Fault::titled(&format!("No Answer From {}", self.product), message) };
        let reply = sent.map_err(|why| unclear(format!("{why} The server may only be reachable from your company network.")))?;
        if reply.ok() && kind(&reply).contains("text/html") {
            return Err(self.page());
        }
        if !reply.ok() {
            return Err(self.trouble(&reply));
        }
        reply.json().map_err(|_| unclear("The server sent an answer this extension does not understand.".into()))
    }

    /// Asks something that has to be sent with POST but changes nothing.
    pub async fn ask(&self, path: &str, body: Value) -> Result<Value, Trouble> {
        let sent = self.request(reqwest::Method::POST, path, &[], "application/json").body(Body::Json(body)).send().await;
        self.read(sent)
    }

    /// Changes something. Sent once; `html` is for functions that answer with a page.
    pub async fn change(&self, method: reqwest::Method, path: &str, body: Option<Value>, html: bool) -> Result<(), Trouble> {
        let mut request = self.request(method, path, &[], if html { "text/html" } else { "application/json" });
        if let Some(body) = body {
            request = request.body(Body::Json(body));
        }
        let reply = request.send().await.map_err(|why| {
            let message = format!("{why} The change may still have gone through; refresh and look before trying again.");
            Trouble { status: 0, fault: Fault::titled(&format!("No Answer From {}", self.product), message) }
        })?;
        if !reply.ok() {
            return Err(self.trouble(&reply));
        }
        if !html && kind(&reply).contains("text/html") {
            return Err(self.page());
        }
        Ok(())
    }
}

/// An id that may be a number or a string.
pub fn id(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 200),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// The rows under `key`, which have to be there.
pub fn rows(answer: &Value, key: &str) -> Result<Vec<Value>, Fault> {
    let rows = if key.is_empty() { answer } else { &answer[key] };
    rows.as_array().cloned().ok_or_else(|| "The server sent an answer this extension does not understand.".into())
}

/// Adds the rows that are not in the list yet.
pub fn append(list: &mut Value, more: Vec<Value>, key: &str) {
    let mut all = array(list).to_vec();
    let mut known: std::collections::HashSet<String> = all.iter().map(|row| text(row, key).to_owned()).collect();
    all.extend(more.into_iter().filter(|row| known.insert(text(row, key).to_owned())));
    *list = Value::Array(all);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn addresses_are_a_scheme_a_host_and_a_path() {
        assert_eq!(address(" https://jira.example.com/ ").as_deref(), Some("https://jira.example.com"));
        assert_eq!(address("example.com:8443/jira//").as_deref(), Some("https://example.com:8443/jira"));
        assert_eq!(address("http://10.0.0.5:8080").as_deref(), Some("http://10.0.0.5:8080"));
        for bad in ["", "ftp://a.example", "https://user:pw@a.example", "https://a.example/?x=1", "https://a.example/#x", "javascript:alert(1)", "🚀 сервер"] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn links_stay_on_the_server() {
        let site = Site::new("Jira", "https://jira.example.com", "t".into()).unwrap();
        assert_eq!(site.link("/browse/A-1"), "https://jira.example.com/browse/A-1");
        assert_eq!([site.link("https://other.example"), site.link("@other.example"), site.link("")], ["", "", ""]);
    }

    #[test]
    fn a_token_with_odd_characters_is_a_setup_problem() {
        for token in ["", "a b", "a\nb", "ключ"] {
            assert!(Site::new("Jira", "https://jira.example.com", token.into()).err().is_some_and(|f| f.settings), "{token}");
        }
    }

    #[test]
    fn failures_are_explained_in_the_words_of_the_server() {
        assert_eq!(details(&json!({"errorMessages": ["A", "B"], "errors": {"x": "C"}})), "A; B; C");
        assert_eq!(details(&json!({"errorMessages": [], "message": "M"})), "M");
        assert_eq!(details(&json!({"error": {"message": "N"}})), "N");
        assert_eq!(details(&json!([1])), "");
    }

    #[test]
    fn repeated_rows_are_left_out() {
        let mut list = json!([{"id": "1"}]);
        append(&mut list, vec![json!({"id": "1"}), json!({"id": "2"}), json!({"id": "2"})], "id");
        assert_eq!(list, json!([{"id": "1"}, {"id": "2"}]));
    }
}
