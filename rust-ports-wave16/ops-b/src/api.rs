//! One HTTP client for all services: address, key and readable failures.
use crate::kit::{text, Fault};
use reqwest::Method;
use serde_json::Value;
use tezbar_port_kit::{ui, web};
use url::{Position, Url};

#[derive(Clone)]
pub struct Api {
    /// The service, as the user knows it.
    pub name: &'static str,
    pub base: String,
    headers: Vec<(&'static str, String)>,
    secret: String,
    /// Whether the address and the key are in the extension settings, and not in a form.
    settings: bool,
}

/// Checks a server address the user typed. Sub-paths stay, trailing slashes go.
pub fn address(raw: &str, name: &str) -> Result<String, Fault> {
    let wrong = |message: &str| Fault::setup(&format!("Check the {name} Address"), message, None);
    let url = Url::parse(raw.trim())
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .ok_or_else(|| wrong("Enter the whole address in the extension settings, starting with http:// or https://."))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(wrong("Remove the user name and password from the address in the extension settings."));
    }
    Ok(url[..Position::AfterPath].trim_end_matches('/').to_owned())
}

/// A key from the settings, or what is missing and where to get it.
pub fn key(preferences: &Value, field: &str, name: &str, label: &str, link: Option<(&str, &str)>) -> Result<String, Fault> {
    let value = text(preferences, field).trim();
    if value.is_empty() {
        return Err(Fault::setup(&format!("Connect to {name}"), format!("Add your {label} in the extension settings."), link));
    }
    if !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(Fault::setup(
            &format!("Check the {label}"),
            format!("The {label} contains spaces or characters that cannot be part of it. Paste it again in the extension settings."),
            link,
        ));
    }
    Ok(value.to_owned())
}

/// One segment of a request path.
pub fn segment(raw: &str) -> String {
    // A dot segment would climb out of the path it is put in.
    if matches!(raw, "." | "..") {
        return "%20".into();
    }
    url::form_urlencoded::byte_serialize(raw.as_bytes()).collect::<String>().replace('+', "%20")
}

/// The address of `path` on the server at `base`. Servers in a sub-path send paths with and without it.
pub fn under(base: &str, path: &str) -> String {
    let path = format!("/{}", path.trim_start_matches('/'));
    if let Ok(url) = Url::parse(base) {
        let own = url.path().trim_end_matches('/');
        if !own.is_empty() && path.strip_prefix(own).is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?'])) {
            return format!("{}{path}", &url[..Position::BeforePath]);
        }
    }
    format!("{base}{path}")
}

impl Api {
    /// `secret` never appears in what this client says. `headers` go with every request.
    pub fn new(name: &'static str, base: impl Into<String>, secret: &str, headers: Vec<(&'static str, String)>) -> Self {
        Self { name, base: base.into(), headers, secret: secret.into(), settings: true }
    }

    /// The address and the key come from a form of the extension.
    pub fn without_settings(self) -> Self {
        Self { settings: false, ..self }
    }

    fn place(&self) -> &'static str {
        if self.settings { "in the extension settings" } else { "of this server" }
    }

    pub fn request(&self, method: Method, path: &str) -> web::Request {
        let request = web::Request::new(method, format!("{}/{path}", self.base)).allow_http();
        self.headers.iter().fold(request, |request, (name, value)| request.header(name, value.clone()))
    }

    pub async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.read(self.request(Method::GET, path)).await
    }

    pub async fn read(&self, request: web::Request) -> Result<Value, Fault> {
        self.answer(self.send(request, false).await?)
    }

    /// A successful reply. `change` tells whether the request changes something.
    pub async fn send(&self, request: web::Request, change: bool) -> Result<web::Reply, Fault> {
        let reply = request.send().await.map_err(|error| self.unreachable(&error, change))?;
        if reply.ok() { Ok(reply) } else { Err(self.refused(&reply)) }
    }

    /// A change. It is sent once. Without an answer nobody knows whether it happened.
    pub async fn write(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let mut request = self.request(method, path).timeout(20);
        if let Some(body) = body {
            request = request.body(web::Body::Json(body));
        }
        // Some answers to a change have no body, or only a word.
        self.send(request, true).await.map(|reply| reply.json().unwrap_or_default())
    }

    pub fn unreachable(&self, error: &str, change: bool) -> Fault {
        let mut message = error.replace("The service", self.name).replace("the service", self.name);
        if change {
            message.push_str(" The change may still have gone through; refresh and look before trying again.");
        }
        Fault { settings: self.settings, ..Fault::titled(&format!("No Answer from {}", self.name), message) }
    }

    pub fn answer(&self, reply: web::Reply) -> Result<Value, Fault> {
        if !reply.ok() {
            return Err(self.refused(&reply));
        }
        if reply.status == 204 {
            return Ok(Value::Null);
        }
        reply.json().map_err(|_| Fault {
            settings: self.settings,
            ..Fault::titled("Unexpected Answer", format!("{} sent something that could not be read. Try again, or check the address and key {}.", self.name, self.place()))
        })
    }

    pub fn refused(&self, reply: &web::Reply) -> Fault {
        let (name, place) = (self.name, self.place());
        let status = reply.status;
        let (title, mut message, settings) = match status {
            300..=399 => ("Wrong Address", format!("{name} redirected the request. Check the address {place}; it may need https://."), true),
            401 => ("Key Not Accepted", format!("{name} did not accept your key. Check it {place}."), true),
            403 => ("Not Allowed", format!("{name} refused this. The key may lack the permission."), true),
            404 => ("Not Found", format!("{name} could not find this. It may be gone, or the address {place} may be wrong."), true),
            429 => ("Too Many Requests", format!("{name} is limiting requests. Try again in a moment."), false),
            500..=599 => ("Server Trouble", format!("{name} is having problems (HTTP {status}). Try again later."), false),
            _ => ("Not Accepted", format!("{name} did not accept the request (HTTP {status})."), false),
        };
        if let Some(reason) = self.reason(reply) {
            message.push_str(&format!(" It said: {reason}"));
        }
        Fault { settings: settings && self.settings, ..Fault::titled(title, message) }
    }

    /// The reason inside an error body, shortened and without the key.
    fn reason(&self, reply: &web::Reply) -> Option<String> {
        let body = reply.json().ok()?;
        let mut line = ui::clean_line(&reason(&body, 0)?, 2000);
        if self.secret.len() > 3 {
            line = line.replace(&self.secret, "***");
        }
        let line: String = line.chars().take(250).collect();
        (!line.is_empty()).then_some(line)
    }
}

fn reason(value: &Value, depth: u8) -> Option<String> {
    if depth > 4 {
        return None;
    }
    match value {
        Value::String(text) => Some(text.clone()).filter(|t| !t.trim().is_empty()),
        Value::Array(list) => list.iter().find_map(|v| reason(v, depth + 1)),
        // `errors` lists the fields that are wrong, so it says more than `message`.
        Value::Object(map) if depth == 0 => ["errors", "details", "message", "Message", "detail", "error", "msg"]
            .iter()
            .filter_map(|key| map.get(*key))
            .find_map(|v| reason(v, depth + 1)),
        Value::Object(map) => ["message", "error", "msg"]
            .iter()
            .filter_map(|key| map.get(*key))
            .chain(map.values())
            .find_map(|v| reason(v, depth + 1)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn reply(status: u16, body: Value) -> web::Reply {
        web::Reply { status, headers: Default::default(), body: body.to_string().into_bytes() }
    }

    #[test]
    fn addresses_keep_sub_paths_and_refuse_nonsense() {
        assert_eq!(address(" https://a.example/tools/ ", "X").unwrap(), "https://a.example/tools");
        assert_eq!(address("http://10.0.0.2:8000?x=1", "X").unwrap(), "http://10.0.0.2:8000");
        for bad in ["", "a.example", "ftp://a.example", "https://me:pw@a.example", "https://"] {
            assert!(address(bad, "X").unwrap_err().settings, "{bad}");
        }
    }

    #[test]
    fn a_sub_path_is_not_repeated() {
        assert_eq!(under("https://a.example", "/d/x?y=1"), "https://a.example/d/x?y=1");
        assert_eq!(under("https://a.example/g", "/g/d/x"), "https://a.example/g/d/x");
        assert_eq!(under("https://a.example/g", "/d/x"), "https://a.example/g/d/x");
        assert_eq!(under("https://a.example/g", "graph"), "https://a.example/g/graph");
    }

    #[test]
    fn segments_stay_segments() {
        assert_eq!(segment("a/b ?#ж"), "a%2Fb%20%3F%23%D0%B6");
        assert_eq!(segment(".."), "%20");
    }

    #[test]
    fn a_refusal_names_the_reason_but_not_the_key() {
        let api = Api::new("Server", "https://a.example", "key-123", vec![]);
        let fault = api.refused(&reply(422, json!({"message": "Invalid", "errors": {"email": ["Почта key-123 занята"]}})));
        assert!(fault.message.ends_with("It said: Почта *** занята"), "{}", fault.message);
        let fault = api.refused(&reply(400, json!({"error": {"message": "nope"}})));
        assert!(fault.message.ends_with("It said: nope"), "{}", fault.message);
        assert!(api.refused(&reply(401, json!("x"))).settings);
        assert!(!api.refused(&reply(503, json!(null))).message.contains("It said"));
    }
}
