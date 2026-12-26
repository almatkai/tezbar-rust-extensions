//! Requests to a service: reads are tried twice, changes are sent exactly once.
use crate::kit::{self, Fault};
use serde_json::Value;
use std::time::Duration;
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::web;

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

    /// A change. It is sent once: without an answer nobody knows whether it happened, and the
    /// message says so and how to find out.
    pub async fn change(&self, request: web::Request, look: &str) -> Result<Value, Fault> {
        self.settled(&request.send().await.map_err(|error| unsure(&error, look))?, look)
    }

    /// What the answer to a change means.
    pub fn settled(&self, reply: &web::Reply, look: &str) -> Result<Value, Fault> {
        if reply.status >= 500 {
            return Err(unsure(&self.refused(reply).message, look));
        }
        if reply.ok() && reply.body.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        if reply.ok() && reply.json().is_err() {
            return Err(unsure(&format!("{} sent an answer that could not be read.", self.name), look));
        }
        self.judge(reply)
    }

    /// The JSON of a good answer. `serde_json` refuses anything nested deeper than 128 levels.
    pub fn judge(&self, reply: &web::Reply) -> Result<Value, Fault> {
        if !reply.ok() {
            return Err(self.refused(reply));
        }
        reply.json().map_err(|_| self.strange())
    }

    pub fn strange(&self) -> Fault {
        Fault::titled("Unexpected Answer", format!("{} sent an answer that could not be read.", self.name))
    }

    /// What the service itself says about a refusal.
    fn said(&self, reply: &web::Reply) -> Option<String> {
        let said = kit::line(&(self.reason)(&reply.json().ok()?)?);
        let said = if self.secret.is_empty() { said } else { said.replace(&self.secret, "•••") };
        (!said.is_empty()).then_some(said)
    }

    pub fn refused(&self, reply: &web::Reply) -> Fault {
        let (name, said) = (self.name, self.said(reply));
        let or = |fallback: String| said.clone().map_or(fallback, |said| format!("{name}: {said}"));
        match reply.status {
            // Without a key there is nothing to check in the settings.
            401 if self.secret.is_empty() => Fault::titled("No Access", or(format!("{name} refused this request (HTTP 401)."))),
            401 => Fault::setup("Not Accepted", format!("{name} did not accept the key. Check it in the extension settings.{}", said.map(|said| format!(" It says: {said}")).unwrap_or_default())),
            403 => Fault::titled("No Access", or(format!("{name} refused this request (HTTP 403)."))),
            404 => Fault::titled("Not Found", or(format!("{name} does not have this (HTTP 404)."))),
            429 => Fault::titled("Too Many Requests", format!("{name} limits how often it can be asked. Wait a minute, then try again.")),
            status @ 500..=599 => Fault::titled("Service Trouble", format!("{name} has problems at the moment (HTTP {status}). Try again later.")),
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

/// The address of a server that the user named, without a slash at its end. One with a user name, a
/// query or a fragment is refused. Plain http is used only if it is written that way.
pub fn server(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw.trim()).ok()?;
    let good = matches!(url.scheme(), "http" | "https") && url.host_str().is_some() && url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none();
    good.then(|| url.as_str().trim_end_matches('/').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_has_a_plain_address() {
        assert_eq!(server(" http://127.0.0.1:3876// ").as_deref(), Some("http://127.0.0.1:3876"));
        assert_eq!(server("https://sp.example.com/api/").as_deref(), Some("https://sp.example.com/api"));
        for bad in ["", "127.0.0.1:3876", "ftp://a.com", "http://u:p@a.com", "http://u@a.com", "http://a.com?x=1", "http://a.com#x", "http://"] {
            assert_eq!(server(bad), None, "{bad}");
        }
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
        assert_eq!(service().refused(&reply(404, "<html>")).message, "Test does not have this (HTTP 404).");
        assert!(service().judge(&reply(200, "{")).is_err());
        assert!(service().judge(&reply(200, &"[".repeat(5000))).is_err());
    }
}
