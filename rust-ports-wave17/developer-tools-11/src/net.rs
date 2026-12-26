//! Requests to a service: reads are tried twice, changes are sent exactly once. After the accepted
//! lane `news-01`.
use crate::kit::{self, Fault};
use serde_json::Value;
use std::time::Duration;
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::web;

/// How to talk about a service, and how it words its errors.
pub struct Service {
    pub name: &'static str,
    /// Never shown, also when the service repeats it.
    pub secret: String,
}

impl Service {
    /// A read. Rate limits and server trouble are waited out once.
    pub async fn read(&self, request: impl Fn() -> web::Request) -> Result<Value, Fault> {
        let offline = |error: String| Fault::titled("No Connection", format!("{} did not answer. {error}", self.name));
        let mut reply = request().send().await.map_err(offline)?;
        let asked = reply.header("retry-after").and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
        if matches!(reply.status, 429 | 502 | 503 | 504) && asked <= 3 {
            let wait = if cfg!(feature = "fixture-network") { 20 } else { 300.max(asked * 1000) };
            tokio::time::sleep(Duration::from_millis(wait)).await;
            reply = request().send().await.map_err(offline)?;
        }
        if !reply.ok() {
            return Err(self.refused(&reply));
        }
        // `serde_json` refuses anything nested deeper than 128 levels.
        reply.json().map_err(|_| self.strange())
    }

    /// A change. It is sent once: without an answer nobody knows whether it happened, and the
    /// message says so and how to find out. Null stands for an answer without content.
    pub async fn change(&self, request: web::Request, look: &str) -> Result<Value, Fault> {
        let reply = request.send().await.map_err(|error| unsure(&error, look))?;
        if reply.status >= 500 {
            return Err(unsure(&self.refused(&reply).message, look));
        }
        if !reply.ok() {
            return Err(self.refused(&reply));
        }
        if reply.body.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        reply.json().map_err(|_| unsure(&format!("{} sent an answer that could not be read.", self.name), look))
    }

    /// For an answer that is not what the service promises.
    pub fn strange(&self) -> Fault {
        Fault::titled("Unexpected Answer", format!("{} sent an answer that could not be read.", self.name))
    }

    /// What the service itself says about a refusal.
    fn said(&self, answer: &Value) -> Option<String> {
        let reason = [&answer["message"], &answer["error"]["message"], &answer["error"]].into_iter().find_map(Value::as_str)?;
        let said = kit::line(reason);
        let said = if self.secret.is_empty() { said } else { said.replace(&self.secret, "•••") };
        (!said.is_empty()).then_some(said)
    }

    fn refused(&self, reply: &web::Reply) -> Fault {
        let name = self.name;
        let said = reply.json().ok().and_then(|answer| self.said(&answer));
        let or = |fallback: String| said.clone().map_or(fallback, |said| format!("{name}: {said}"));
        match reply.status {
            // Nothing is sent on to another address, because the key would go there as well.
            300..=399 => Fault::titled("The Address Has Moved", format!("{name} wants to send this request on to another address. That is not done, because it could give away the key.")),
            401 => Fault::setup("Not Accepted", format!("{name} did not accept the key. Check it in the extension settings.{}", said.map(|said| format!(" It says: {said}")).unwrap_or_default())),
            403 => Fault::setup("No Access", or(format!("{name} refused this request. The key may lack the permission for it."))),
            404 => Fault::titled("Not Found", or(format!("{name} does not have this (HTTP 404)."))),
            429 => Fault::titled("Too Many Requests", format!("{name} limits how often it can be asked. Wait a minute, then try again.")),
            status @ 500..=599 => Fault::titled("Service Trouble", or(format!("{name} has problems at the moment (HTTP {status}). Try again later."))),
            status => Fault::titled("Request Refused", or(format!("{name} answered with HTTP {status}."))),
        }
    }
}

fn unsure(error: &str, look: &str) -> Fault {
    Fault::titled("No Confirmation", format!("{error} The change may have arrived all the same. {look}"))
}

/// One part of a path. It cannot lead to another place.
pub fn part(raw: &str) -> String {
    if raw.chars().all(|c| c == '.') { "_".into() } else { sdk::encode_component(raw) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_where_they_are() {
        assert_eq!([part(".."), part("a/b?c"), part("abc-1")], ["_", "a%2Fb%3Fc", "abc-1"]);
    }

    #[test]
    fn refusals_name_the_reason_but_never_the_key() {
        let service = Service { name: "Test", secret: "s3cret".into() };
        let reply = |status: u16, body: &str| web::Reply { status, headers: Default::default(), body: body.as_bytes().to_vec() };
        assert_eq!(service.refused(&reply(422, r#"{"message": "Bad key s3cret\nhere"}"#)).message, "Test: Bad key ••• here");
        assert_eq!(service.refused(&reply(400, r#"{"error": {"message": "x"}}"#)).message, "Test: x");
        assert_eq!(service.refused(&reply(400, r#"{"error": "y"}"#)).message, "Test: y");
        assert!(service.refused(&reply(401, "")).settings);
        assert!(service.refused(&reply(302, "")).title.contains("Moved"));
        assert_eq!(service.refused(&reply(404, "<html>")).message, "Test does not have this (HTTP 404).");
    }
}
