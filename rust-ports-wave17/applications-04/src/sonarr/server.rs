//! The Sonarr servers of the settings and how they are asked.
use crate::kit::{self, text, Fault};
use reqwest::Method;
use serde_json::Value;
use tezbar_port_kit::{ui, web::{Body, Request}};

/// A library with thousands of series is a long answer.
const LONGEST: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub struct Server {
    pub id: &'static str,
    pub name: String,
    pub url: String,
    key: String,
}

/// The address of a server. The host is meant to be a bare name, but `host:port`, `host/path` and
/// whole addresses are understood too.
fn address(host: &str, port: &str, base: &str, protocol: &str) -> String {
    let (mut protocol, mut port) = (if protocol == "https" { "https" } else { "http" }.to_owned(), port.trim().to_owned());
    let host = host.trim();
    let whole = url::Url::parse(host).ok().filter(|url| matches!(url.scheme(), "http" | "https"));
    let (host, path) = if let Some(url) = whole {
        protocol = url.scheme().to_owned();
        // A whole address says everything: without a port it means the usual one.
        port = url.port().map(|port| port.to_string()).unwrap_or_default();
        (url.host_str().unwrap_or_default().to_owned(), url.path().to_owned())
    } else {
        let (host, path) = host.split_once('/').unwrap_or((host, ""));
        let own = host.rsplit_once(':').filter(|(name, port)| !name.is_empty() && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
        port = own.map_or(port, |(_, port)| port.to_owned());
        (own.map_or(host, |(name, _)| name).to_owned(), path.to_owned())
    };
    if host.is_empty() {
        return String::new();
    }
    let base = [base, path.as_str()].map(|part| part.trim().trim_matches('/')).into_iter().find(|part| !part.is_empty()).map(|part| format!("/{part}"));
    let port = if port.is_empty() { port } else { format!(":{port}") };
    format!("{protocol}://{host}{port}{}", base.unwrap_or_default())
}

/// The first server is always there; the second only when it is switched on and complete.
pub fn all(preferences: &Value) -> Vec<Server> {
    let read = |key: &str| text(preferences, key).trim().to_owned();
    let named = |key: &str, otherwise: &str| Some(ui::clean_line(&read(key), 100)).filter(|name| !name.is_empty()).unwrap_or_else(|| otherwise.into());
    let first = Server { id: "primary", name: named("instanceName", "Main"), url: address(&read("host"), &read("port"), &read("base"), &read("http")), key: read("apiKey") };
    let second = Server {
        id: "secondary",
        name: named("secondaryInstanceName", "Second Instance"),
        url: address(&read("secondaryHost"), &read("secondaryPort"), &read("secondaryBase"), &read("secondaryHttp")),
        key: read("secondaryApiKey"),
    };
    let usable = preferences["enableSecondaryInstance"] == true && !second.url.is_empty() && !second.key.is_empty();
    if usable { vec![first, second] } else { vec![first] }
}

/// What the second server lacks, if it is switched on.
pub fn incomplete(preferences: &Value) -> Option<String> {
    let lacks = |key: &str| text(preferences, key).trim().is_empty();
    let missing: Vec<&str> = [("secondaryHost", "Second Instance Host"), ("secondaryApiKey", "Second Instance API Key")].into_iter().filter(|(key, _)| lacks(key)).map(|(_, name)| name).collect();
    (preferences["enableSecondaryInstance"] == true && !missing.is_empty()).then(|| format!("Missing {}", missing.join(" and ")))
}

/// The reason Sonarr gives for a refusal.
fn reason(answer: &Value) -> String {
    let found = [&answer["message"], &answer["error"], &answer[0]["errorMessage"]].into_iter().find_map(Value::as_str).unwrap_or_default();
    ui::clean_line(found, 300)
}

impl Server {
    pub async fn ask(&self, method: Method, path: &str, body: Option<Value>, seconds: u64) -> Result<Value, Fault> {
        if self.url.is_empty() || self.key.is_empty() {
            return Err(Fault::setup("Sonarr Is Not Set Up", format!("Enter the host and the API key of {} in the extension settings. The key is in Sonarr under Settings, General.", self.name)));
        }
        if !self.key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Fault::setup("Wrong API Key", format!("The API key of {} contains characters that no key has. Copy it again from Sonarr, Settings, General.", self.name)));
        }
        let change = method != Method::GET;
        let mut request = Request::new(method, format!("{}/api/v3{path}", self.url)).allow_http().timeout(seconds).limit(LONGEST).header("X-Api-Key", self.key.as_str());
        if let Some(body) = body {
            request = request.body(Body::Json(body));
        }
        let sent = if change { kit::write(request).await } else { request.send().await };
        let reply = sent.map_err(|error| Fault::setup("Sonarr Cannot Be Reached", format!("{}: {error} The address is {}.", self.name, self.url)))?;
        if reply.status == 401 {
            return Err(Fault::setup("Wrong API Key", format!("{} did not accept the API key. Copy it from Sonarr, Settings, General.", self.name)));
        }
        if !reply.ok() {
            let reason = reply.json().map(|answer| reason(&answer)).unwrap_or_default();
            if !reason.is_empty() {
                return Err(Fault::titled("Sonarr Reported a Problem", format!("API returned {}: {reason}", reply.status)));
            }
        }
        kit::judge(&reply, &self.name)
    }

    pub async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.ask(Method::GET, path, None, 15).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn addresses_of_every_shape_are_understood() {
        for (given, expected) in [
            (["tv.local", "8989", "", "http"], "http://tv.local:8989"),
            (["tv.local:80", "8989", "/sonarr/", "https"], "https://tv.local:80/sonarr"),
            (["tv.local/shows", "", "", ""], "http://tv.local/shows"),
            (["https://tv.example.org", "8989", "", "http"], "https://tv.example.org"),
            (["HTTP://tv.example.org:81/a/", "8989", "", "https"], "http://tv.example.org:81/a"),
            (["https://tv.example.org/a", "8989", "b", ""], "https://tv.example.org/b"),
            ([" ", "8989", "x", ""], ""),
        ] {
            assert_eq!(address(given[0], given[1], given[2], given[3]), expected, "{given:?}");
        }
    }

    #[test]
    fn the_second_server_must_be_complete() {
        let mut settings = json!({"host": "a", "port": "1", "apiKey": "k", "secondaryHost": "b"});
        assert_eq!((all(&settings).len(), incomplete(&settings)), (1, None));
        settings["enableSecondaryInstance"] = json!(true);
        assert_eq!((all(&settings).len(), incomplete(&settings)), (1, Some("Missing Second Instance API Key".into())));
        settings["secondaryApiKey"] = json!("k2");
        assert_eq!((all(&settings)[1].name.as_str(), incomplete(&settings)), ("Second Instance", None));
    }

    #[test]
    fn reasons_are_found() {
        assert_eq!(reason(&json!({"message": "No\nroom"})), "No room");
        assert_eq!(reason(&json!([{"errorMessage": "Taken"}])), "Taken");
        assert_eq!(reason(&json!("x")), "");
    }
}
