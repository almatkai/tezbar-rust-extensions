//! Talking to Attio: the access of the token, reading, and changing things once.
use crate::kit::{self, array, text, Fault};
use crate::net::{part, Service};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tezbar_port_kit::web::{Body, Reply, Request};

const BASE: &str = "https://api.attio.com/v2/";
const LOOK: &str = "Look for it in Attio before you try again.";
/// One page. The service counts how much the whole workspace asks for.
pub const PAGE: usize = 50;

pub const OBJECTS: &[&str] = &["object_configuration:read"];
pub const NEW_OBJECT: &[&str] = &["object_configuration:read-write"];
pub const RECORDS: &[&str] = &["record_permission:read", "object_configuration:read"];
pub const CHANGE_RECORDS: &[&str] = &["record_permission:read-write", "object_configuration:read"];
pub const LISTS: &[&str] = &["list_configuration:read"];
pub const NOTES: &[&str] = &["note:read", "object_configuration:read", "record_permission:read"];
pub const CHANGE_NOTES: &[&str] = &["note:read-write", "object_configuration:read", "record_permission:read"];
pub const TASKS: &[&str] = &["task:read", "object_configuration:read", "record_permission:read", "user_management:read"];
pub const CHANGE_TASKS: &[&str] = &["task:read-write", "object_configuration:read", "record_permission:read", "user_management:read"];
pub const MEMBERS: &[&str] = &["user_management:read"];
pub const WEBHOOKS: &[&str] = &["webhook:read"];
pub const CHANGE_WEBHOOKS: &[&str] = &["webhook:read-write"];

/// The parts of `needed` that the token does not have. Permission to write includes reading.
pub fn missing<'a>(account: &Value, needed: &[&'a str]) -> Vec<&'a str> {
    let granted: Vec<&str> = text(account, "scope").split(' ').collect();
    needed.iter().copied().filter(|scope| !granted.contains(scope) && !(scope.ends_with(":read") && granted.contains(&format!("{scope}-write").as_str()))).collect()
}

/// Answers that are the same for a while: who the token belongs to, objects, attributes, members.
/// They live in memory only, and every change through this extension forgets them.
type Memory = Mutex<HashMap<(String, String), (Instant, Value)>>;

fn memory() -> &'static Memory {
    static MEMORY: OnceLock<Memory> = OnceLock::new();
    MEMORY.get_or_init(Memory::default)
}

const FRESH: Duration = Duration::from_secs(60);

fn reason(answer: &Value) -> Option<String> {
    let message = answer["message"].as_str()?;
    Some(answer["code"].as_str().map_or(message.to_owned(), |code| format!("{code}: {message}")))
}

pub struct Client {
    service: Service,
    /// The answer to `self`: scope, workspace and member.
    pub account: Value,
}

impl Client {
    /// Checks the token and that it may do what the screen needs.
    pub async fn open(payload: &Value, needed: &[&str]) -> Result<Self, Fault> {
        let secret = kit::token(payload, "access_token", "Access Token", "Create an access token in Attio, under Workspace Settings and Developers, and paste it into the settings.")?;
        let mut client = Self { service: Service { name: "Attio", reason, secret }, account: Value::Null };
        client.account = client.remembered("self").await?;
        if client.account["active"] != true || !missing(&client.account, needed).is_empty() {
            // The access may have been changed in Attio a moment ago.
            client.forget();
            client.account = client.remembered("self").await?;
        }
        if client.account["active"] != true {
            return Err(rejected());
        }
        let missing = missing(&client.account, needed);
        if missing.is_empty() {
            return Ok(client);
        }
        let how = "Give the token this access in Attio, under Workspace Settings, Developers and your token, then refresh.";
        Err(Fault::titled("More Access Needed", format!("This needs {}. {how}", missing.join(" and "))).with("Open Attio Settings", "open", "https://app.attio.com/_/settings/developers"))
    }

    pub fn may(&self, needed: &[&str]) -> bool {
        missing(&self.account, needed).is_empty()
    }

    /// The address of a page of the web app.
    pub fn page(&self, route: &str) -> String {
        let slug = text(&self.account, "workspace_slug");
        format!("https://app.attio.com/{}/{route}", if slug.is_empty() { "_".to_owned() } else { part(slug) })
    }

    fn fault(&self, path: &str, reply: &Reply) -> Fault {
        let kind = reply.json().ok().and_then(|answer| answer["type"].as_str().map(str::to_owned)).unwrap_or_default();
        let fault = match reply.status {
            429 => {
                let when = reply.header("retry-after").and_then(|raw| wait(raw, chrono::Utc::now())).map_or("in a moment".to_owned(), |seconds| format!("in about {seconds} seconds"));
                Fault::titled("Too Many Requests", format!("Attio limits how often this workspace can be asked. Try again {when}."))
            }
            // A token that cannot even be asked about itself is not a token.
            400..=499 if path == "self" => rejected(),
            403 if kind == "auth_error" => rejected(),
            _ => self.service.refused(reply),
        };
        let message = fault.message.clone();
        fault.with("Copy Error", "copy", json!({"text": message, "said": "Error Copied"}))
    }

    async fn read(&self, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let request = || {
            let url = format!("{BASE}{path}");
            match &body {
                Some(body) => Request::post(url, body.clone()),
                None => Request::get(url),
            }
            .bearer(&self.service.secret)
        };
        let reply = self.service.ask(request).await?;
        if !reply.ok() {
            return Err(self.fault(path, &reply));
        }
        self.service.judge(&reply)
    }

    /// The `data` of an answer.
    pub async fn get(&self, path: &str) -> Result<Value, Fault> {
        Ok(self.read(path, None).await?["data"].take())
    }

    pub async fn list(&self, path: &str) -> Result<Vec<Value>, Fault> {
        rows(self.get(path).await?)
    }

    /// A question that is too long for an address. It changes nothing.
    pub async fn query(&self, path: &str, body: Value) -> Result<Vec<Value>, Fault> {
        rows(self.read(path, Some(body)).await?["data"].take())
    }

    /// Creates, changes or deletes something. Sent once.
    pub async fn send(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| Fault::unknown())?;
        let request = Request::new(method, format!("{BASE}{path}")).body(body.map_or(Body::Empty, Body::Json)).bearer(&self.service.secret);
        self.forget();
        Ok(self.service.change(request, LOOK).await?["data"].take())
    }

    fn forget(&self) {
        if let Ok(mut memory) = memory().lock() {
            memory.retain(|(secret, _), _| *secret != self.service.secret);
        }
    }

    async fn remembered(&self, path: &str) -> Result<Value, Fault> {
        let key = (self.service.secret.clone(), path.to_owned());
        let known = memory().lock().ok().and_then(|memory| memory.get(&key).filter(|(at, _)| at.elapsed() < FRESH).map(|(_, value)| value.clone()));
        if let Some(known) = known {
            return Ok(known);
        }
        let mut answer = self.read(path, None).await?;
        // Only the question about the token itself is answered without `data`.
        let value = if path == "self" { answer } else { answer["data"].take() };
        self.keep(key, &value);
        Ok(value)
    }

    fn keep(&self, key: (String, String), value: &Value) {
        if let Ok(mut memory) = memory().lock() {
            memory.retain(|_, (at, _)| at.elapsed() < FRESH);
            memory.insert(key, (Instant::now(), value.clone()));
        }
    }

    pub async fn objects(&self) -> Result<Vec<Value>, Fault> {
        rows(self.remembered("objects").await?)
    }

    /// The attributes of an object that are in use, reduced to what lists and forms need.
    pub async fn attributes(&self, object: &str) -> Result<Vec<Value>, Fault> {
        let mut found = vec![];
        for start in (0..2000).step_by(100) {
            let page = rows(self.remembered(&format!("objects/{}/attributes?limit=100&offset={start}", part(object))).await?)?;
            let last = page.len() < 100;
            found.extend(page);
            if last {
                break;
            }
        }
        Ok(found.iter().filter(|one| one["is_archived"] != true && !text(one, "api_slug").is_empty()).map(attribute).collect())
    }

    /// The names of the members by their id. Without permission there are none.
    pub async fn members(&self) -> Result<BTreeMap<String, String>, Fault> {
        if !self.may(MEMBERS) {
            return Ok(BTreeMap::new());
        }
        let members = rows(self.remembered("workspace_members").await?)?;
        Ok(members.iter().map(|one| (text(&one["id"], "workspace_member_id").to_owned(), full_name(one))).filter(|(id, _)| !id.is_empty()).collect())
    }

    /// The choices of a select or status attribute.
    pub async fn choices(&self, object: &str, attribute: &str, kind: &str) -> Result<Vec<String>, Fault> {
        let what = if kind == "status" { "statuses" } else { "options" };
        let found = rows(self.remembered(&format!("objects/{}/attributes/{}/{what}", part(object), part(attribute))).await?)?;
        Ok(found.iter().filter(|one| one["is_archived"] != true).map(|one| text(one, "title").to_owned()).filter(|title| !title.is_empty()).collect())
    }

    pub async fn record(&self, object: &str, id: &str) -> Result<Value, Fault> {
        let record = self.get(&format!("objects/{}/records/{}", part(object), part(id))).await?;
        slim(&record).ok_or_else(|| Fault::titled("Unexpected Answer", "Attio did not send the record."))
    }
}

fn rows(answer: Value) -> Result<Vec<Value>, Fault> {
    match answer {
        Value::Array(rows) => Ok(rows),
        _ => Err(Fault::titled("Unexpected Answer", "Attio did not send a list.")),
    }
}

fn rejected() -> Fault {
    Fault::setup("Attio Rejected This Access Token", "Create a new access token in Attio, under Workspace Settings and Developers, and paste it into the settings.")
}

/// How many seconds to wait. The header holds a number of seconds or a date.
fn wait(raw: &str, now: chrono::DateTime<chrono::Utc>) -> Option<i64> {
    let seconds = raw.trim().parse::<i64>().ok();
    let until = || chrono::DateTime::parse_from_rfc2822(raw.trim()).ok().map(|at| at.with_timezone(&chrono::Utc).signed_duration_since(now).num_seconds());
    seconds.or_else(until).map(|seconds| seconds.clamp(0, 86_400))
}

pub fn full_name(member: &Value) -> String {
    let name = kit::line(&format!("{} {}", text(member, "first_name"), text(member, "last_name")));
    if name.is_empty() { kit::line(text(member, "email_address")) } else { name }
}

fn attribute(raw: &Value) -> Value {
    let fixed = raw["is_default_value_enabled"] == true && raw["default_value"]["type"] == "static";
    json!({
        "slug": raw["api_slug"], "title": kit::line(raw["title"].as_str().unwrap_or(text(raw, "api_slug"))), "type": raw["type"], "id": raw["id"]["attribute_id"],
        "required": raw["is_required"] == true, "writable": raw["is_writable"] == true, "many": raw["is_multiselect"] == true,
        "default": raw["is_default_value_enabled"] == true, "ticked": if fixed { raw["default_value"]["template"][0]["value"].clone() } else { Value::Null },
        "currency": raw["config"]["currency"]["default_currency_code"], "allowed": raw["config"]["record_reference"]["allowed_object_ids"],
    })
}

/// A record without what only the history needs.
pub fn slim(record: &Value) -> Option<Value> {
    let id = text(&record["id"], "record_id");
    if id.is_empty() {
        return None;
    }
    let mut values = Map::new();
    for (slug, list) in record["values"].as_object().into_iter().flatten() {
        let current = array(list).iter().filter(|value| value["active_until"].is_null()).map(|value| {
            let mut value = value.clone();
            if let Some(fields) = value.as_object_mut() {
                for name in ["active_from", "active_until", "created_by_actor"] {
                    fields.remove(name);
                }
            }
            value
        });
        let current: Vec<Value> = current.collect();
        if !current.is_empty() {
            values.insert(slug.clone(), current.into());
        }
    }
    Some(json!({"id": id, "url": record["web_url"], "values": values}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writing_includes_reading() {
        let account = json!({"scope": "note:read-write object_configuration:read"});
        assert_eq!(missing(&account, NOTES), ["record_permission:read"]);
        assert_eq!(missing(&account, NEW_OBJECT), ["object_configuration:read-write"]);
        assert_eq!(missing(&json!({}), MEMBERS), MEMBERS);
    }

    #[test]
    fn waiting_times_come_as_seconds_or_dates() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-05-23T14:42:01Z").unwrap().with_timezone(&chrono::Utc);
        assert_eq!(wait("30", now), Some(30));
        assert_eq!(wait("Sat, 23 May 2026 14:42:31 GMT", now), Some(30));
        assert_eq!(wait("Sat, 23 May 2020 14:42:31 GMT", now), Some(0));
        assert_eq!(wait("soon", now), None);
    }

    #[test]
    fn records_keep_only_current_values() {
        let record = json!({"id": {"record_id": "r"}, "web_url": "u", "values": {"a": [{"value": 1, "active_until": null, "active_from": "x"}, {"value": 2, "active_until": "y"}], "b": []}});
        assert_eq!(slim(&record), Some(json!({"id": "r", "url": "u", "values": {"a": [{"value": 1}]}})));
        assert_eq!(slim(&json!({})), None);
    }

    #[test]
    fn fixed_defaults_of_checkboxes_are_known() {
        let raw = |kind: &str| json!({"api_slug": "vip", "title": "VIP", "is_default_value_enabled": true, "default_value": {"type": kind, "template": [{"attribute_type": "checkbox", "value": true}]}});
        assert_eq!(attribute(&raw("static"))["ticked"], true);
        assert_eq!(attribute(&raw("dynamic"))["ticked"], Value::Null);
    }
}
