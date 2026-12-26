//! Requests to a service: reads are tried twice, changes are sent exactly once.
use crate::kit::{self, Fault};
use serde_json::Value;
use std::time::Duration;
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::web;
use url::Url;

/// How to talk about a service, and how it words its errors.
pub struct Service {
    pub name: &'static str,
    /// Finds the reason inside the JSON of a refusal.
    pub reason: fn(&Value) -> Option<String>,
    /// Never shown, also when the service repeats it.
    pub secret: String,
}

impl Service {
    /// A read. Rate limits and server trouble are waited out once.
    pub async fn read(&self, request: impl Fn() -> web::Request) -> Result<Value, Fault> {
        self.judge(&self.ask(request).await?)
    }

    pub async fn ask(&self, request: impl Fn() -> web::Request) -> Result<web::Reply, Fault> {
        let offline = |error: String| Fault::titled("No Connection", format!("{} did not answer. {error}", self.name));
        let reply = request().send().await.map_err(offline)?;
        let asked = reply.header("retry-after").and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
        if !matches!(reply.status, 429 | 502 | 503 | 504) || asked > 3 {
            return Ok(reply);
        }
        let wait = if cfg!(feature = "fixture-network") { 20 } else { 300.max(asked * 1000) };
        tokio::time::sleep(Duration::from_millis(wait)).await;
        request().send().await.map_err(offline)
    }

    /// The text of a page.
    pub async fn page(&self, request: impl Fn() -> web::Request) -> Result<String, Fault> {
        let reply = self.ask(request).await?;
        if reply.ok() { Ok(reply.text()) } else { Err(self.refused(&reply)) }
    }

    /// A change. It is sent once: without an answer nobody knows whether it happened, and the
    /// message says so and how to find out.
    pub async fn once(&self, request: web::Request, look: &str) -> Result<web::Reply, Fault> {
        let reply = request.send().await.map_err(|error| unsure(&error, look))?;
        if reply.status >= 500 {
            return Err(unsure(&self.refused(&reply).message, look));
        }
        if reply.ok() { Ok(reply) } else { Err(self.refused(&reply)) }
    }

    /// The same, with what the service says about it. Null stands for an empty answer.
    pub async fn change(&self, request: web::Request, look: &str) -> Result<Value, Fault> {
        let reply = self.once(request, look).await?;
        if reply.body.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        reply.json().map_err(|_| unsure(&format!("{} sent an answer that could not be read.", self.name), look))
    }

    /// The JSON of a good answer. `serde_json` refuses anything nested deeper than 128 levels.
    pub fn judge(&self, reply: &web::Reply) -> Result<Value, Fault> {
        if !reply.ok() {
            return Err(self.refused(reply));
        }
        reply.json().map_err(|_| self.strange())
    }

    /// For an answer that is not what the service promises.
    pub fn strange(&self) -> Fault {
        Fault::titled("Unexpected Answer", format!("{} sent an answer that could not be read.", self.name))
    }

    /// What the service itself says about a refusal.
    pub fn said(&self, answer: &Value) -> Option<String> {
        let said = kit::line(&(self.reason)(answer)?);
        let said = if self.secret.is_empty() { said } else { said.replace(&self.secret, "•••") };
        (!said.is_empty()).then_some(said)
    }

    pub fn refused(&self, reply: &web::Reply) -> Fault {
        let name = self.name;
        let said = reply.json().ok().and_then(|answer| self.said(&answer));
        let or = |fallback: String| said.clone().map_or(fallback, |said| format!("{name}: {said}"));
        match reply.status {
            // Nothing is sent on to another address, because the key would go there as well.
            300..=399 => Fault::setup("The Address Has Moved", format!("{name} wants to send this request on to another address, which could give away the key. If the address is in the extension settings, enter the final one there.")),
            401 => Fault::setup("Not Accepted", format!("{name} did not accept the key. Check it in the extension settings.{}", said.map(|said| format!(" It says: {said}")).unwrap_or_default())),
            403 => Fault::titled("No Access", or(format!("{name} refused this request (HTTP 403)."))),
            404 => Fault::titled("Not Found", or(format!("{name} does not have this (HTTP 404)."))),
            429 => Fault::titled("Too Many Requests", format!("{name} limits how often it can be asked. Wait a minute, then try again.")),
            status @ 500..=599 => Fault::titled("Service Trouble", or(format!("{name} has problems at the moment (HTTP {status}). Try again later."))),
            status => Fault::titled("Request Refused", or(format!("{name} answered with HTTP {status}."))),
        }
    }
}

pub fn unsure(error: &str, look: &str) -> Fault {
    Fault::titled("No Confirmation", format!("{error} The change may have arrived all the same. {look}"))
}

/// `base` with a query made of `pairs`.
pub fn address(base: &str, pairs: &[(&str, &str)]) -> String {
    let query: Vec<String> = pairs.iter().map(|(name, value)| format!("{name}={}", sdk::encode_component(value))).collect();
    if query.is_empty() { base.to_owned() } else { format!("{base}?{}", query.join("&")) }
}

/// One part of a path. It cannot lead to another place.
pub fn part(raw: &str) -> String {
    if raw.chars().all(|c| c == '.') { "_".into() } else { sdk::encode_component(raw) }
}

/// The address of the user's own server in a setting, without a slash at its end. Whatever could
/// send the key elsewhere or get lost when a path is added, such as a user name or a query, is
/// refused.
pub fn server(payload: &Value, setting: &str, name: &str, example: &str) -> Result<String, Fault> {
    let raw = kit::pref(payload, setting);
    if raw.is_empty() {
        return Err(Fault::setup("Server Address Needed", format!("Enter the address of your {name} server in the extension settings, such as {example}.")));
    }
    let good = |url: &Url| {
        matches!(url.scheme(), "https" | "http")
            && url.host_str().is_some_and(|host| !host.is_empty())
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    };
    let url = Url::parse(&raw).ok().filter(|url| raw.len() < 2000 && good(url));
    let wrong = || Fault::setup("Check the Server Address", format!("The {name} address in the extension settings has to look like {example}: with https:// or http:// at the start, and without a user name, a question mark or a # in it."));
    Ok(url.ok_or_else(wrong)?.as_str().trim_end_matches('/').to_owned())
}

/// A request to that server. Plain http is used only when the setting says so.
pub fn at(server: &str, method: reqwest::Method, path: &str) -> web::Request {
    let request = web::Request::new(method, format!("{server}{path}"));
    if server.starts_with("http://") { request.allow_http() } else { request }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_server_address_leads_nowhere_else() {
        let check = |raw: &str| server(&json!({"preferences": {"url": raw}}), "url", "Test", "https://rss.example.com").ok();
        for (raw, wanted) in [
            (" https://Rss.Example.com/ ", "https://rss.example.com"),
            ("http://192.168.1.10:8080", "http://192.168.1.10:8080"),
            ("https://a.example/rss//", "https://a.example/rss"),
            ("https://a.example/x/../rss", "https://a.example/rss"),
            ("http://home.local", "http://home.local"),
        ] {
            assert_eq!(check(raw).as_deref(), Some(wanted), "{raw}");
        }
        for bad in ["", "rss.example.com", "ftp://a.example", "https://a.example@evil.test/", "https://a.example?x=", "https://a.example/#", "https://", "file:///srv/x", "javascript:1"] {
            assert_eq!(check(bad), None, "{bad}");
        }
        assert!(at("http://home.local", reqwest::Method::GET, "/x").allow_http);
        assert!(!at("https://home.local", reqwest::Method::GET, "/x").allow_http);
    }

    #[test]
    fn paths_stay_where_they_are() {
        assert_eq!([part(".."), part("a/b?c"), part("abc-1")], ["_", "a%2Fb%3Fc", "abc-1"]);
        assert_eq!(address("https://a.test/x", &[("q", "а&б"), ("n", "1")]), "https://a.test/x?q=%D0%B0%26%D0%B1&n=1");
    }

    fn service() -> Service {
        Service { name: "Test", reason: |answer| answer["message"].as_str().map(str::to_owned), secret: "s3cret".into() }
    }

    fn reply(status: u16, body: &str) -> web::Reply {
        web::Reply { status, headers: Default::default(), body: body.as_bytes().to_vec() }
    }

    #[test]
    fn refusals_name_the_reason_but_never_the_key() {
        let fault = service().refused(&reply(422, r#"{"message": "Bad key s3cret\nhere"}"#));
        assert_eq!(fault.message, "Test: Bad key ••• here");
        assert!(service().refused(&reply(401, "")).settings);
        assert!(service().refused(&reply(302, "")).settings);
        assert_eq!(service().refused(&reply(404, "<html>")).message, "Test does not have this (HTTP 404).");
        assert!(service().judge(&reply(200, "{")).is_err());
        assert!(service().judge(&reply(200, &"[".repeat(5000))).is_err());
    }
}
