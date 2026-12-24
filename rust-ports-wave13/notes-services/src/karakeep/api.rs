//! Requests to the user's server.
use super::{batch, NAME};
use crate::shared::{self as s, Failure};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};
use url::Url;

/// Saved pages come with their whole text, so lists can be large.
const LIMIT: usize = 16 * 1024 * 1024;

pub struct Api {
    pub base: String,
    key: String,
    headers: Vec<(String, String)>,
    verbose: bool,
}

impl Api {
    pub fn new(payload: &Value, verbose: bool) -> Result<Self, String> {
        let prefs = &payload["preferences"];
        if ui::text(prefs, "apiUrl").trim().is_empty() {
            return Err("Add the address of your Karakeep server in the extension settings.".into());
        }
        Ok(Self {
            base: s::base_address(ui::text(prefs, "apiUrl"))?,
            key: s::credential(payload, "apiKey", "Karakeep API key")?,
            headers: custom_headers(ui::text(prefs, "customHeaders"))?,
            verbose,
        })
    }

    pub fn secrets(&self) -> Vec<&str> {
        std::iter::once(self.key.as_str()).chain(self.headers.iter().map(|(_, v)| v.as_str())).collect()
    }

    pub fn page(&self, path: &str) -> String {
        format!("{}/{path}", self.base)
    }

    /// The host and port, if the server runs on this computer.
    pub fn local(&self) -> Option<(String, u16)> {
        let url = Url::parse(&self.base).ok()?;
        let host = url.host_str()?.trim_matches(['[', ']']).to_owned();
        let local = host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
        local.then_some((host, url.port_or_known_default()?))
    }

    pub fn is_local(&self) -> bool {
        self.local().is_some()
    }

    fn request(&self, method: Method, path: &str, body: Value) -> Request {
        let mut request = Request::new(method, self.page(path)).allow_http().limit(LIMIT);
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        if !body.is_null() {
            request.body = Body::Json(body);
        }
        request.header("Accept", "application/json").bearer(&self.key)
    }

    /// Method, path without its query, and the result. Never keys, texts or addresses.
    fn log(&self, method: &Method, path: &str, failure: Option<&Failure>) {
        if self.verbose {
            let path = path.split('?').next().unwrap_or_default();
            let result = failure.map_or("ok".to_owned(), |f| format!("failed, HTTP {}", f.status));
            eprintln!("karakeep {method} {path}: {result}");
        }
    }

    pub async fn send(&self, method: Method, path: &str, body: Value) -> Result<Value, Failure> {
        let result = s::json(self.request(method.clone(), path, body), NAME, &self.secrets()).await;
        self.log(&method, path, result.as_ref().err());
        result
    }

    /// For changes whose answer may be empty. Returns the status.
    pub async fn done(&self, method: Method, path: &str, body: Value) -> Result<u16, Failure> {
        let result = s::call(self.request(method.clone(), path, body), NAME, &self.secrets()).await;
        self.log(&method, path, result.as_ref().err());
        result.map(|reply| reply.status)
    }

    /// Creates something. True when the server says it existed already.
    pub async fn create(&self, path: &str, body: Value) -> Result<(Value, bool), Failure> {
        let request = self.request(Method::POST, path, body);
        let result = s::call(request, NAME, &self.secrets()).await;
        self.log(&Method::POST, path, result.as_ref().err());
        let reply = result?;
        let value = reply.json().ok().filter(|v| s::plain_id(ui::text(v, "id"))).ok_or(Failure {
            text: "Karakeep sent an answer that could not be read. Check that the server address is right.".into(),
            unsure: true,
            status: reply.status,
        })?;
        Ok((value, reply.status == 200))
    }

    pub async fn get(&self, path: &str) -> Result<Value, Failure> {
        self.send(Method::GET, path, Value::Null).await
    }

    /// Everything of a list endpoint that may or may not come in pages.
    pub async fn all(&self, path: &str, key: &str) -> Result<Vec<Value>, Failure> {
        let mut found: Vec<Value> = vec![];
        let mut cursor = String::new();
        for _ in 0..10 {
            let page = if cursor.is_empty() { path.to_owned() } else { format!("{path}?cursor={}", sdk::encode_component(&cursor)) };
            let reply = self.get(&page).await?;
            let list = reply[key].as_array().or_else(|| reply.as_array()).cloned().ok_or_else(|| {
                Failure::from("Karakeep sent an answer that could not be read. Check that the server address is right.")
            })?;
            found.extend(list.into_iter().filter(|x| s::plain_id(ui::text(x, "id"))));
            match reply["nextCursor"].as_str() {
                Some(next) if next != cursor => cursor = next.to_owned(),
                _ => break,
            }
        }
        Ok(found)
    }

    pub async fn search(&self, text: &str) -> Result<Vec<Value>, Failure> {
        let input = sdk::encode_component(&batch(json!({"text": text})).to_string());
        let reply = self.get(&format!("api/trpc/bookmarks.searchBookmarks?batch=1&input={input}")).await?;
        reply[0]["result"]["data"]["json"]["bookmarks"]
            .as_array()
            .cloned()
            .ok_or_else(|| "Karakeep sent a search result that could not be read.".into())
    }

    pub async fn summarize(&self, id: &str) -> Result<(), Failure> {
        let input = batch(json!({"bookmarkId": id}));
        self.done(Method::POST, "api/trpc/bookmarks.summarizeBookmark?batch=1", input).await.map(|_| ())
    }

    /// A stored picture. Its bytes are checked before they are shown.
    pub async fn picture(&self, asset: &str, room: usize) -> Option<String> {
        if !s::plain_id(asset) {
            return None;
        }
        let request = self.request(Method::GET, &format!("api/assets/{asset}"), Value::Null).limit(room * 3 / 4);
        let reply = s::call(request, NAME, &self.secrets()).await.ok()?;
        s::picture(&reply.body)
    }
}

/// `{"Name": "value"}` or one `Name: value` per line. The key of the settings always wins
/// over an Authorization header given here.
fn custom_headers(text: &str) -> Result<Vec<(String, String)>, String> {
    let text = text.trim();
    let pairs: Vec<(String, String)> = if text.is_empty() {
        vec![]
    } else if text.starts_with('{') {
        let parsed: Value = serde_json::from_str(text).map_err(|_| "Custom Headers is not valid JSON. Correct it in the extension settings.")?;
        parsed
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, value)| (name.clone(), value.as_str().map_or_else(|| value.to_string(), str::to_owned)))
            .collect()
    } else {
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| line.split_once(':').map(|(n, v)| (n.to_owned(), v.to_owned())))
            .collect::<Option<_>>()
            .ok_or("Custom Headers needs one \"Name: Value\" per line. Correct it in the extension settings.")?
    };
    let mut headers = vec![];
    for (name, value) in pairs {
        let (name, value) = (name.trim().to_owned(), value.trim().to_owned());
        let good_name = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
        if !good_name || value.is_empty() || !value.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
            return Err("Custom Headers has a name or value that cannot be sent. Correct it in the extension settings.".into());
        }
        let own = ["authorization", "host", "accept", "content-length", "content-type", "transfer-encoding", "connection", "accept-encoding"];
        if !own.contains(&name.to_ascii_lowercase().as_str()) {
            headers.push((name, value));
        }
    }
    Ok(headers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_from_json_or_lines() {
        let want = vec![("X-Id".to_owned(), "a: b".to_owned())];
        assert_eq!(custom_headers(r#"{"X-Id": "a: b", "authorization": "x"}"#).unwrap(), want);
        assert_eq!(custom_headers("X-Id: a: b\r\n\n").unwrap(), want);
        assert!(custom_headers("  ").unwrap().is_empty());
        for bad in ["{\"X\":", "no colon", "Bad Name: x", "X: ключ", "X:", "{\"X\": \"a\\nb\"}"] {
            let error = custom_headers(bad).unwrap_err();
            assert!(!error.contains("ключ"), "{error}");
        }
    }

    #[test]
    fn only_loopback_is_local() {
        let api = |url: &str| Api::new(&json!({"preferences": {"apiUrl": url, "apiKey": "k"}}), false).unwrap().local();
        assert_eq!(api("http://localhost:3000/"), Some(("localhost".into(), 3000)));
        assert_eq!(api("http://[::1]:3000"), Some(("::1".into(), 3000)));
        assert_eq!(api("http://192.168.1.5:3000"), None);
        assert_eq!(api("https://127.example.com"), None);
    }
}
