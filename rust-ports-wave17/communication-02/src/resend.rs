//! Resend: e-mails, inboxes, contacts, domains and keys through the Resend API. The user gives an
//! own API key; the sign-in of the original belongs to its author's app.
mod account;
mod careers;
mod inboxes;
mod mails;

use crate::kit::{self, text, After, App, Fault, Page, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::hash::{DefaultHasher, Hash, Hasher};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};

const API: &str = "https://api.resend.com";
pub const SITE: &str = "https://resend.com";
/// Rows of one list, however often more are asked for.
const MOST: usize = 300;

struct Resend<'a> {
    command: &'a str,
    preferences: &'a Value,
}

/// An id as a part of a path.
fn part(id: &str) -> String {
    sdk::encode_component(id)
}

pub struct Api(String);

impl Api {
    fn new(preferences: &Value) -> Result<Self, Fault> {
        let key = text(preferences, "api_key").trim();
        if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(Fault::setup("Add a Resend API Key", "Create a key with “Full access” in Resend and enter it in the extension settings.").link("Create an API Key", &format!("{SITE}/api-keys")));
        }
        Ok(Self(key.to_owned()))
    }

    /// Resend says in a sentence what is wrong; everything else is told by the status.
    fn judge(&self, reply: Reply) -> Result<Value, Fault> {
        let said = if (400..500).contains(&reply.status) { reply.json().unwrap_or_default() } else { Value::Null };
        let (name, message) = (text(&said, "name"), ui::clean_line(text(&said, "message"), 500).replace(&self.0, "[hidden]"));
        if reply.status == 401 || ["missing_api_key", "invalid_api_key", "restricted_api_key"].contains(&name) {
            let hint = "Resend did not accept the API key. It has to exist and to have “Full access”.";
            return Err(Fault::setup("Key Not Accepted", hint).link("Open API Keys", &format!("{SITE}/api-keys")));
        }
        kit::judge(reply, "Resend").map_err(|fault| {
            // The first attempt with this content is still on its way.
            let unsure = fault.unsure || name == "concurrent_idempotent_requests";
            let title = if name.is_empty() || name.len() > 60 { fault.title } else { kit::title_case(name) };
            Fault { title, message: if message.is_empty() { fault.message } else { message }, unsure, ..Fault::from("") }
        })
    }

    pub async fn get(&self, path: &str) -> Result<Value, Fault> {
        // A long newsletter with its HTML and text takes some room.
        self.judge(kit::read(|| Request::get(format!("{API}{path}")).bearer(&self.0).timeout(20).limit(16 * 1024 * 1024)).await?)
    }

    pub async fn send(&self, method: Method, path: &str, body: Body) -> Result<Value, Fault> {
        self.judge(kit::write(Request::new(method, format!("{API}{path}")).bearer(&self.0).timeout(100).body(body)).await?)
    }

    /// Sends a mail. Resend does nothing for a second request with the same key, so the same
    /// content can be tried again after a failure without arriving twice.
    async fn mail(&self, path: &str, key: &str, body: Value) -> Result<Value, Fault> {
        let request = Request::post(format!("{API}{path}"), body).bearer(&self.0).header("Idempotency-Key", key).timeout(100);
        self.judge(kit::write(request).await?)
    }

    /// Fetches a page of a list into `screen[field]`, behind what is there when more is asked for.
    async fn page(&self, screen: &mut Value, field: &str, path: &str) -> Result<(), Fault> {
        let mut known = if screen["appending"] == true { kit::objects(&screen[field]) } else { vec![] };
        let mut path = path.to_owned();
        if let Some(last) = known.last() {
            path.push_str(if path.contains('?') { "&" } else { "?" });
            path.push_str(&format!("after={}", part(&kit::id(&last["id"]))));
        }
        let answer = self.get(&path).await?;
        for mut entry in kit::objects(&answer["data"]) {
            let id = kit::id(&entry["id"]);
            entry["id"] = json!(id);
            if known.len() < MOST && !id.is_empty() && !known.iter().any(|old| old["id"] == entry["id"]) {
                known.push(entry);
            }
        }
        screen["more"] = json!(answer["has_more"] == true && known.len() < MOST);
        screen[field] = known.into();
        Ok(())
    }
}

/// Asks, then sends a mail once. `None` when the user decided against it. The key stays with the
/// content: a second attempt with the same content is safe, and with other content it is a new mail.
async fn deliver(ctx: &ExtensionContext, api: &Api, screen: &mut Value, path: &str, question: (&str, &str), body: Value) -> Result<Option<Value>, Fault> {
    let mut hasher = DefaultHasher::new();
    body.to_string().hash(&mut hasher);
    let print = format!("{:x}", hasher.finish());
    let same = text(&screen["draft"], "print") == print;
    if !same && !kit::sendable(ctx, screen).await? {
        return Ok(None);
    }
    if !kit::confirm(ctx, question.0, question.1, "Send").await? {
        return Ok(None);
    }
    if !same {
        screen["draft"] = json!({"print": print, "key": format!("tezbar-{}", kit::random_hex(16)?)});
    }
    let answer = api.mail(path, text(&screen["draft"], "key"), body).await;
    let answer = kit::sent(screen, answer).map_err(|fault| if fault.unsure { Fault { message: "There was no answer, so the mail may have been sent. Sending the same mail again from here is safe: Resend does not send it twice.".into(), ..fault } } else { fault })?;
    screen["draft"] = Value::Null;
    Ok(Some(answer))
}

/// `a, b` from a list of addresses.
fn joined(value: &Value) -> String {
    let one = value.as_str().map(str::to_owned);
    one.unwrap_or_else(|| kit::array(value).iter().filter_map(Value::as_str).take(100).collect::<Vec<_>>().join(", "))
}

fn or<'a>(value: &'a str, other: &'a str) -> &'a str {
    if value.trim().is_empty() { other } else { value }
}

/// The date of an entry; Resend uses two ways to write it.
fn date(entry: &Value, field: &str) -> Value {
    kit::note(kit::moment(text(entry, field), kit::DAY))
}

fn reference(view: &mut View, page: &str) -> String {
    view.action("View API Reference", "open", format!("{SITE}/docs/api-reference/{page}"))
}

impl App for Resend<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = Api::new(self.preferences)?;
        match self.command {
            "emails" | "received-emails" => mails::load(&api, screen).await,
            "inboxes" => inboxes::load(&api, screen).await,
            "careers" => careers::load(&api, screen).await,
            _ => account::load(ctx, &api, screen).await,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match self.command {
            "emails" | "received-emails" => mails::draw(self.preferences, screen, view),
            "inboxes" => inboxes::draw(screen, view),
            "careers" => careers::draw(screen, view),
            _ => account::draw(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let api = Api::new(self.preferences)?;
        match self.command {
            "emails" | "received-emails" => mails::act(ctx, &api, verb, &data, payload, screen).await,
            "inboxes" => inboxes::act(ctx, &api, verb, &data, payload, screen).await,
            "careers" => careers::act(ctx, &api, verb, &data, payload, screen).await,
            _ => account::act(ctx, &api, verb, &data, payload, screen).await,
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Resend { command, preferences: &payload["preferences"] }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_are_told_without_the_key() {
        let api = Api::new(&json!({"api_key": " re_secret "})).unwrap();
        let judge = |status, body: Value| api.judge(Reply { status, headers: Default::default(), body: body.to_string().into_bytes() });
        assert_eq!(judge(200, json!({"id": "1"})).unwrap()["id"], "1");
        let fault = judge(422, json!({"name": "validation_error", "message": "Bad re_secret\nfrom"})).unwrap_err();
        assert_eq!((fault.title.as_str(), fault.message.as_str(), fault.unsure), ("Validation Error", "Bad [hidden] from", false));
        assert!(judge(403, json!({"name": "invalid_api_key"})).unwrap_err().settings);
        assert!(judge(409, json!({"name": "concurrent_idempotent_requests"})).unwrap_err().unsure);
        assert!(judge(502, json!("x")).unwrap_err().unsure);
        assert_eq!(judge(429, json!([])).unwrap_err().title, "Too Many Requests");
        assert!(Api::new(&json!({})).is_err() && Api::new(&json!({"api_key": "a b"})).is_err());
    }

    #[test]
    fn every_screen_survives_missing_data() {
        for command in ["api_keys", "domains", "emails", "received-emails", "inboxes", "contacts", "careers"] {
            let app = Resend { command, preferences: &Value::Null };
            for kind in ["api_keys", "domains", "emails", "received-emails", "inboxes", "contacts", "careers", "key-new", "domain-new", "records", "contact", "email", "send", "received", "threads", "thread", "reply", "apply", "review", "submitted"] {
                for filler in [Value::Null, json!(5), json!([1, {}, {"id": "x", "to": 5, "attachments": [1, {}]}])] {
                    let mut screen = json!({"kind": kind});
                    for field in ["keys", "domains", "emails", "inboxes", "threads", "contacts", "segments", "positions", "records", "email", "thread", "position", "answers"] {
                        screen[field] = filler.clone();
                    }
                    let page = app.draw(&screen, &mut View::default());
                    assert!(page.root["type"].is_string(), "{command} {kind}");
                }
            }
        }
    }
}
