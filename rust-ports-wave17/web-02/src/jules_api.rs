//! The requests to the Jules API of Google. Reads may be repeated, everything else is sent once.
use crate::{
    jules_data as data,
    kit::{self, text, Fault},
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_port_kit::web::{Body, Reply, Request};

const BASE: &str = "https://jules.googleapis.com/v1alpha";
const SERVICE: &str = "Jules";
const KEYS: (&str, &str) = ("Get an API Key", "https://jules.google.com/settings/api");
/// Pages of one list. A longer list is cut.
const PAGES: usize = 20;
/// One page of activities can hold several pictures and large changes.
const PAGE_BYTES: usize = 48 << 20;
const ALL_BYTES: usize = 120 << 20;

#[derive(Clone)]
pub struct Jules(String);

impl Jules {
    pub fn open(preferences: &Value) -> Result<Self, Fault> {
        let (label, url) = KEYS;
        let key = kit::setting(preferences, "julesApiKey").ok_or_else(|| Fault::setup("API Key Needed", "Add your Jules API key in the extension settings.").link(label, url))?;
        if !kit::printable(key) {
            return Err(Fault::setup("API Key Not Usable", "The Jules API key in the extension settings has characters that no key has.").link(label, url));
        }
        Ok(Self(key.to_owned()))
    }

    fn ask(&self, method: Method, path: &str) -> Request {
        Request::new(method, format!("{BASE}/{path}")).header("X-Goog-Api-Key", self.0.as_str()).timeout(60)
    }

    fn judge(&self, reply: &Reply) -> Result<Value, Fault> {
        if reply.ok() {
            return reply.json().map_err(|_| kit::unreadable(SERVICE));
        }
        let answer = reply.json().unwrap_or_default();
        let said = kit::show(&answer["error"]["message"]).replace(&self.0, "…");
        let mut fault = kit::refused(reply.status, SERVICE);
        // Google answers a wrong key with 400.
        if matches!(reply.status, 401 | 403) || (reply.status == 400 && said.contains("API key")) {
            let message = if reply.status == 403 && !said.is_empty() { format!("Jules refused this request: {said}") } else { "Jules did not accept the API key. Check it in the extension settings.".into() };
            fault = Fault { status: reply.status, ..Fault::setup("API Key Not Accepted", message).link(KEYS.0, KEYS.1) };
        } else if reply.status < 500 && reply.status != 429 && !said.is_empty() {
            fault.message = format!("{} It says: {}", fault.message, kit::cut(&said, 300));
        }
        Err(fault)
    }

    async fn get(&self, path: &str, limit: usize) -> Result<(Value, usize), Fault> {
        let reply = kit::read(|| self.ask(Method::GET, path).limit(limit)).await?;
        Ok((self.judge(&reply)?, reply.body.len()))
    }

    /// All entries of a list, and whether that is really all.
    async fn all(&self, path: &str, name: &str, size: &str, keep: impl Fn(Value) -> Value) -> Result<(Vec<Value>, bool), Fault> {
        let (mut rows, mut next, mut bytes) = (vec![], String::new(), 0);
        for _ in 0..PAGES {
            let (answer, length) = self.get(&page(path, size, &next), PAGE_BYTES).await?;
            rows.extend(kit::rows(&answer, name, SERVICE)?.into_iter().map(&keep));
            bytes += length;
            let token = text(&answer, "nextPageToken");
            if token.is_empty() || token == next {
                return Ok((rows, true));
            }
            if bytes > ALL_BYTES {
                break;
            }
            next = token.to_owned();
        }
        Ok((rows, false))
    }

    /// One page of sessions, newest first, and the token of the next page.
    pub async fn sessions(&self, token: &str) -> Result<(Vec<Value>, String), Fault> {
        let (answer, _) = self.get(&page("sessions", "20", token), PAGE_BYTES).await?;
        let rows = kit::rows(&answer, "sessions", SERVICE)?.iter().filter_map(data::session).collect();
        Ok((rows, text(&answer, "nextPageToken").to_owned()))
    }

    /// `name` comes from `data::session`, so it is safe in an address.
    pub async fn session(&self, name: &str) -> Result<Value, Fault> {
        let (answer, _) = self.get(name, PAGE_BYTES).await?;
        data::session(&answer).ok_or_else(|| kit::unreadable(SERVICE))
    }

    /// The activities of a session, oldest first, and whether these are all.
    pub async fn activities(&self, session: &str, with_media: bool) -> Result<(Vec<Value>, bool), Fault> {
        let keep = |activity| if with_media { activity } else { data::light(activity) };
        self.all(&format!("{session}/activities"), "activities", "50", keep).await
    }

    pub async fn sources(&self) -> Result<Vec<Value>, Fault> {
        let (rows, _) = self.all("sources", "sources", "100", |source| data::source(&source).unwrap_or_default()).await?;
        Ok(rows.into_iter().filter(Value::is_object).collect())
    }

    /// Something Jules acts on. It is sent once: after a missing answer nobody knows whether it
    /// arrived, and a second try could start the work twice.
    async fn act(&self, path: &str, body: Value) -> Result<Value, Fault> {
        const UNKNOWN: &str = "It may have arrived all the same. Look at the session in Jules before you try again.";
        let reply = self.ask(Method::POST, path).body(Body::Json(body)).send().await.map_err(|why| Fault::titled("No Answer From Jules", format!("{}. {UNKNOWN}", why.trim_end_matches('.'))))?;
        if reply.status >= 500 {
            return Err(Fault::titled("No Clear Answer From Jules", format!("Jules has problems at the moment (HTTP {}). {UNKNOWN}", reply.status)));
        }
        if !reply.ok() {
            return self.judge(&reply);
        }
        Ok(reply.json().unwrap_or_default())
    }

    pub async fn launch(&self, request: Value) -> Result<Value, Fault> {
        self.act("sessions", request).await
    }

    pub async fn message(&self, session: &str, words: &str) -> Result<(), Fault> {
        self.act(&format!("{session}:sendMessage"), json!({"prompt": words})).await.map(|_| ())
    }

    pub async fn approve(&self, session: &str) -> Result<(), Fault> {
        self.act(&format!("{session}:approvePlan"), json!({})).await.map(|_| ())
    }
}

fn page(path: &str, size: &str, token: &str) -> String {
    if token.is_empty() { kit::address(path, &[("pageSize", size)]) } else { kit::address(path, &[("pageSize", size), ("pageToken", token)]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_key_leads_to_the_settings_and_is_never_repeated() {
        let jules = Jules::open(&json!({"julesApiKey": " secret-1 "})).unwrap();
        let reply = |status, body: Value| Reply { status, headers: Default::default(), body: serde_json::to_vec(&body).unwrap() };
        let error = |message: &str| json!({"error": {"message": message}});
        for (status, message) in [(400, "API key not valid: secret-1"), (401, "no"), (403, "No access for secret-1")] {
            let fault = jules.judge(&reply(status, error(message))).unwrap_err();
            assert!(fault.settings && fault.link.is_some() && !fault.message.contains("secret"), "{fault:?}");
        }
        let fault = jules.judge(&reply(400, error("The branch\u{7} is missing secret-1"))).unwrap_err();
        assert!(!fault.settings && fault.message.ends_with("It says: The branch is missing …"), "{fault:?}");
        assert!(!jules.judge(&reply(503, error("secret-1"))).unwrap_err().message.contains('…'));
        assert!(jules.judge(&reply(404, json!([]))).unwrap_err().message.contains("404"));
        for bad in [json!({}), json!({"julesApiKey": "ключ"}), json!({"julesApiKey": "a b"})] {
            assert!(Jules::open(&bad).err().unwrap().settings);
        }
    }

    #[test]
    fn a_page_token_stays_one_value() {
        assert_eq!(page("sessions", "20", ""), "sessions?pageSize=20");
        assert_eq!(page("sessions", "20", "a&b=/"), "sessions?pageSize=20&pageToken=a%26b%3D%2F");
    }
}
