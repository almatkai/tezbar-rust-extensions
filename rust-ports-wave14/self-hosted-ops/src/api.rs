//! One HTTP client for the servers the user runs: address, key and readable failures.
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
    header: (&'static str, String),
    secret: String,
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

/// A key from the settings, or what is missing.
pub fn key(preferences: &Value, field: &str, name: &str, label: &str) -> Result<String, Fault> {
    let value = text(preferences, field).trim();
    if value.is_empty() {
        return Err(Fault::setup(&format!("Connect to {name}"), format!("Add your {label} in the extension settings."), None));
    }
    if !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(Fault::setup(
            &format!("Check the {label}"),
            format!("The {label} contains spaces or characters that cannot be part of it. Paste it again in the extension settings."),
            None,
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

impl Api {
    pub fn new(name: &'static str, base: String, header: &'static str, secret: String) -> Self {
        let value = if header == "Authorization" && !secret.is_empty() { format!("Bearer {secret}") } else { secret.clone() };
        Self { name, base, header: (header, value), secret }
    }

    /// The address of a page of the server, for the browser.
    pub fn page(&self, path: &str) -> String {
        format!("{}/{path}", self.base)
    }

    pub fn request(&self, method: Method, path: &str) -> web::Request {
        let request = web::Request::new(method, format!("{}/{path}", self.base)).allow_http().header("Accept", "application/json");
        if self.header.1.is_empty() { request } else { request.header(self.header.0, self.header.1.clone()) }
    }

    pub async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.read(self.request(Method::GET, path)).await
    }

    pub async fn read(&self, request: web::Request) -> Result<Value, Fault> {
        let reply = request.send().await.map_err(|error| self.unreachable(&error, false))?;
        self.answer(reply)
    }

    /// A change. It is sent once. Without an answer nobody knows whether it happened.
    pub async fn write(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let mut request = self.request(method, path).timeout(20);
        if let Some(body) = body {
            request = request.body(web::Body::Json(body));
        }
        let reply = request.send().await.map_err(|error| self.unreachable(&error, true))?;
        // Some answers to a change have no body, or only a word.
        if reply.ok() {
            return Ok(reply.json().unwrap_or_default());
        }
        Err(self.refused(&reply))
    }

    fn unreachable(&self, error: &str, change: bool) -> Fault {
        let mut message = error.replace("The service", self.name).replace("the service", self.name);
        if change {
            message.push_str(" The change may still have gone through; refresh and look before trying again.");
        }
        Fault { settings: true, ..Fault::titled(&format!("No Answer from {}", self.name), message) }
    }

    pub fn answer(&self, reply: web::Reply) -> Result<Value, Fault> {
        if !reply.ok() {
            return Err(self.refused(&reply));
        }
        if reply.status == 204 {
            return Ok(Value::Null);
        }
        reply.json().map_err(|_| Fault {
            settings: true,
            ..Fault::titled("Unexpected Answer", format!("{} sent something that could not be read. Check that the address in the settings is right.", self.name))
        })
    }

    pub fn refused(&self, reply: &web::Reply) -> Fault {
        let name = self.name;
        let status = reply.status;
        let (title, mut message, settings) = match status {
            300..=399 => ("Wrong Address", format!("{name} redirected the request. Check the address in the settings; it may need https://."), true),
            401 => ("Key Not Accepted", format!("{name} did not accept your key. Check it in the extension settings."), true),
            403 => ("Not Allowed", format!("{name} refused this. The key may lack the permission."), true),
            404 => ("Not Found", format!("{name} could not find this. It may be gone, or the address in the settings may be wrong."), true),
            429 => ("Too Many Requests", format!("{name} is limiting requests. Try again in a moment."), false),
            500..=599 => ("Server Trouble", format!("{name} is having problems (HTTP {status}). Try again later."), false),
            _ => ("Not Accepted", format!("{name} did not accept the request (HTTP {status})."), false),
        };
        if let Some(reason) = self.reason(reply) {
            message.push_str(&format!(" It said: {reason}"));
        }
        Fault { settings, ..Fault::titled(title, message) }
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
        Value::Object(map) if depth == 0 => ["errors", "details", "message", "Message", "detail", "error"]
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
    fn segments_stay_segments() {
        assert_eq!(segment("a/b ?#ж"), "a%2Fb%20%3F%23%D0%B6");
        assert_eq!(segment(".."), "%20");
    }

    #[test]
    fn a_refusal_names_the_reason_but_not_the_key() {
        let api = Api::new("Server", "https://a.example".into(), "Authorization", "key-123".into());
        let fault = api.refused(&reply(422, json!({"message": "Invalid", "errors": {"email": ["Почта key-123 занята"]}})));
        assert!(fault.message.ends_with("It said: Почта *** занята"), "{}", fault.message);
        let fault = api.refused(&reply(400, json!({"error": {"message": "nope"}})));
        assert!(fault.message.ends_with("It said: nope"), "{}", fault.message);
        assert!(api.refused(&reply(401, json!("x"))).settings);
        assert!(!api.refused(&reply(503, json!(null))).message.contains("It said"));
    }
}
