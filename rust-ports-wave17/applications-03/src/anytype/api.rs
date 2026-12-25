//! The local API of the Anytype app: requests, pages of results, and pairing with the app.
use crate::{kit::{self, array, text, Fault}, secrets};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web::{Reply, Request}};

const VERSION: &str = "2025-11-08";
const STORE: &str = "key";
/// The title of the fault that means: pair again.
pub const REFUSED: &str = "Pairing Ended";
const MOST: usize = 100;

/// One page of a list.
#[derive(Default)]
pub struct Found {
    pub rows: Vec<Value>,
    pub more: bool,
    pub total: u64,
}

#[derive(Clone)]
pub struct Api {
    base: String,
    key: String,
    /// The key was typed into the settings instead of being made by pairing.
    configured: bool,
}

/// The path of an API address, with every part made safe.
pub fn path(parts: &[&str]) -> String {
    parts.iter().map(|part| sdk::encode_component(part)).collect::<Vec<_>>().join("/")
}

fn base(preferences: &Value) -> Result<String, Fault> {
    let raw = Some(text(preferences, "apiUrl").trim().trim_end_matches('/')).filter(|s| !s.is_empty()).unwrap_or("http://127.0.0.1:31009");
    let known = url::Url::parse(raw).ok().filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some() && url.username().is_empty() && url.query().is_none());
    known.map(|_| raw.to_owned()).ok_or_else(|| Fault::setup("Check the API URL", "The API URL in the settings must look like http://127.0.0.1:31009.", None))
}

fn offline() -> Fault {
    let message = "Open the Anytype app on this computer, then refresh. If it is open, check the API URL in the extension settings.";
    Fault { link: Some(("Open Anytype".into(), "app".into())), ..Fault::titled("Anytype Does Not Answer", message) }
}

fn judge(reply: Reply, configured: bool) -> Result<Value, Fault> {
    let theirs = reply.header("anytype-version").unwrap_or_default().to_owned();
    match reply.status {
        200..=299 if reply.body.is_empty() => Ok(json!({})),
        401 if configured => Err(Fault::setup("Key Refused", "Anytype does not accept the API key from the settings. Correct it, or remove it to pair again.", None)),
        401 => Err(Fault::titled(REFUSED, "Anytype no longer accepts this extension. Pair it again.")),
        403 => Err(Fault::titled("No Access", "You may not do this in this channel.")),
        404 => Err(Fault::titled("Not Found", "Anytype does not know this. It may have been deleted.")),
        410 => Err(Fault::titled("Deleted", "This was deleted in Anytype.")),
        400..=499 if reply.status != 429 && !theirs.is_empty() && theirs != VERSION => {
            let which = if theirs.as_str() < VERSION { "the Anytype app" } else { "this extension" };
            Err(Fault::titled("Versions Differ", format!("Anytype and this extension speak different versions of the API. Update {which}.")))
        }
        400 => {
            let said = reply.json().map(|body| ui::clean_line(text(&body, "message"), 200)).unwrap_or_default();
            Err(Fault::titled("Request Refused", if said.is_empty() { "Anytype did not accept this.".to_owned() } else { format!("Anytype answered: {said}") }))
        }
        _ => kit::judge(reply, "Anytype"),
    }
}

impl Api {
    /// `None` when the extension has to be paired with the app first.
    pub async fn open(ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Self>, Fault> {
        let base = base(preferences)?;
        let typed = text(preferences, "apiKey").trim();
        if !typed.is_empty() {
            return Ok(Some(Self { base, key: typed.to_owned(), configured: true }));
        }
        let saved = secrets::load(ctx, STORE).await?;
        // A key goes only to the address it was made for.
        let known = saved["base"] == base.as_str() && !text(&saved, "key").is_empty();
        Ok(known.then(|| Self { base, key: text(&saved, "key").to_owned(), configured: false }))
    }

    fn request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Request, Fault> {
        let address = format!("{}/v1/{path}", self.base);
        let mut request = Request::new(method.parse().map_err(|_| "Bad method")?, address);
        if let Some(body) = body {
            request = request.body(tezbar_port_kit::web::Body::Json(body));
        }
        let request = request.header("Anytype-Version", VERSION).allow_http().timeout(20);
        Ok(if self.key.is_empty() { request } else { request.bearer(&self.key) })
    }

    async fn read(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        // Checked once here, so that repeating it cannot fail.
        self.request(method, path, body.clone())?;
        let make = || self.request(method, path, body.clone()).unwrap_or_else(|_| Request::get(""));
        judge(kit::read(make).await.map_err(|_| offline())?, self.configured)
    }

    pub async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.read("GET", path, None).await
    }

    /// A single record. Answers wrap it in a field named after what it is.
    pub async fn one(&self, path: &str, kind: &str) -> Result<Value, Fault> {
        let mut answer = self.get(path).await?;
        let record = answer.get_mut(wrapper(kind)).map(Value::take).filter(Value::is_object);
        record.ok_or_else(|| Fault::titled("Unreadable Answer", "Anytype sent something this extension does not understand."))
    }

    /// A change. It is sent once.
    pub async fn send(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let reply = kit::write(self.request(method, path, body)?).await;
        judge(reply.map_err(|_| Fault::titled("No Answer", "Anytype did not answer. The change may still have been made; refresh and look before trying again."))?, self.configured)
    }

    pub async fn page(&self, path: &str, query: &str, offset: usize, limit: usize) -> Result<Found, Fault> {
        let (offset, limit) = (offset.to_string(), limit.to_string());
        let mut pairs = vec![("offset", offset.as_str()), ("limit", limit.as_str())];
        if !query.is_empty() {
            pairs.push(("name", query));
        }
        Ok(found(self.get(&kit::address(path, &pairs)).await?))
    }

    /// Everything in a list, up to 500 entries.
    pub async fn all(&self, path: &str) -> Result<Vec<Value>, Fault> {
        let mut rows = vec![];
        for index in 0..5 {
            let next = self.page(path, "", index * MOST, MOST).await?;
            rows.extend(next.rows);
            if !next.more {
                break;
            }
        }
        Ok(rows)
    }

    /// Searches one channel, or all of them.
    pub async fn search(&self, space: Option<&str>, body: Value, offset: usize, limit: usize) -> Result<Found, Fault> {
        let path = space.map_or_else(|| "search".to_owned(), |space| path(&["spaces", space, "search"]));
        let address = kit::address(&path, &[("offset", &offset.to_string()), ("limit", &limit.to_string())]);
        Ok(found(self.read("POST", &address, Some(body)).await?))
    }

    /// A small picture that Anytype serves on this computer, as an image address.
    pub async fn picture(self, address: String) -> Option<String> {
        use base64::Engine;
        let host = |raw: &str| url::Url::parse(raw).ok().filter(|u| matches!(u.scheme(), "http" | "https")).map(|u| (u.host_str().map(str::to_owned), u.port()));
        let (theirs, own) = (host(&address)?, host(&self.base)?);
        // Only this computer or the configured one, never an address someone put into an object.
        if theirs.0 != own.0 && theirs.0.as_deref() != Some("127.0.0.1") {
            return None;
        }
        let mut request = Request::get(format!("{address}{}width=64", if address.contains('?') { "&" } else { "?" })).allow_http().timeout(2).limit(24 * 1024);
        if theirs == own {
            request = request.bearer(&self.key);
        }
        let reply = request.send().await.ok().filter(Reply::ok)?;
        let kind = match reply.body.as_slice() {
            [0xff, 0xd8, ..] => "jpeg",
            [0x89, b'P', b'N', b'G', ..] => "png",
            [b'G', b'I', b'F', ..] => "gif",
            [b'R', b'I', b'F', b'F', ..] => "webp",
            _ => return None,
        };
        Some(format!("data:image/{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(&reply.body)))
    }
}

/// The field around a single record in answers.
fn wrapper(kind: &str) -> &str {
    match kind {
        "properties" => "property",
        many => many.trim_end_matches('s'),
    }
}

fn found(mut answer: Value) -> Found {
    let (more, total) = (answer["pagination"]["has_more"] == true, answer["pagination"]["total"].as_u64().unwrap_or(0));
    let rows = answer.get_mut("data").and_then(Value::as_array_mut).map(std::mem::take).unwrap_or_default();
    Found { rows, more, total }
}

/// Makes Anytype show a code and returns the number of this attempt.
pub async fn challenge(preferences: &Value) -> Result<String, Fault> {
    let api = Api { base: base(preferences)?, key: String::new(), configured: false };
    let request = api.request("POST", "auth/challenges", Some(json!({"app_name": "Tezbar"})))?;
    let answer = judge(request.send().await.map_err(|_| offline())?, false)?;
    let id = ui::clean_line(text(&answer, "challenge_id"), 300);
    if id.is_empty() { Err(Fault::titled("Unreadable Answer", "Anytype did not start the pairing. Update the Anytype app.")) } else { Ok(id) }
}

/// Exchanges the code for a key. `false` when the code is wrong.
pub async fn exchange(ctx: &ExtensionContext, preferences: &Value, id: &str, code: &str) -> Result<bool, Fault> {
    let api = Api { base: base(preferences)?, key: String::new(), configured: false };
    let request = api.request("POST", "auth/api_keys", Some(json!({"challenge_id": id, "code": code})))?;
    let reply = request.send().await.map_err(|_| offline())?;
    if matches!(reply.status, 400 | 401 | 403) {
        return Ok(false);
    }
    let answer = judge(reply, false)?;
    let key = text(&answer, "api_key").to_owned();
    if key.is_empty() {
        return Err(Fault::titled("Unreadable Answer", "Anytype answered without a key. Start the pairing again."));
    }
    let saved = json!({"base": api.base, "key": key});
    secrets::update(ctx, STORE, move |store| {
        *store = saved;
        Ok(())
    })
    .await?;
    Ok(true)
}

pub async fn forget(ctx: &ExtensionContext) -> Result<(), Fault> {
    Ok(secrets::remove(ctx, STORE).await?)
}

/// The ids in a list of records or of plain ids.
pub fn ids(list: &Value) -> Vec<String> {
    array(list).iter().filter_map(|entry| entry.as_str().or(entry["id"].as_str())).filter(|id| !id.is_empty()).map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked() {
        let read = |url: &str| base(&json!({"apiUrl": url}));
        assert_eq!(read("").unwrap(), "http://127.0.0.1:31009");
        assert_eq!(read(" http://127.0.0.1:31012/ ").unwrap(), "http://127.0.0.1:31012");
        for bad in ["мир", "ftp://a", "http://u:p@a/", "http://a/?x=1"] {
            assert!(read(bad).unwrap_err().settings, "{bad}");
        }
        assert_eq!(path(&["spaces", "a/../b", "objects"]), "spaces/a%2F..%2Fb/objects");
    }

    #[test]
    fn answers_are_judged() {
        let reply = |status, version: &str, body: &str| {
            let mut headers = reqwest::header::HeaderMap::new();
            headers.insert("anytype-version", version.parse().unwrap());
            Reply { status, headers, body: body.into() }
        };
        assert_eq!(judge(reply(401, VERSION, ""), false).unwrap_err().title, REFUSED);
        assert!(judge(reply(401, VERSION, ""), true).unwrap_err().settings);
        assert!(judge(reply(400, "2025-01-01", ""), false).unwrap_err().message.contains("the Anytype app"));
        assert!(judge(reply(400, "2027-01-01", ""), false).unwrap_err().message.contains("this extension"));
        assert!(judge(reply(400, VERSION, "{\"message\":\"bad name\"}"), false).unwrap_err().message.contains("bad name"));
        assert_eq!(judge(reply(204, VERSION, ""), false).unwrap(), json!({}));
        assert_eq!(["objects", "properties", "types"].map(wrapper), ["object", "property", "type"]);
        let page = found(json!({"data": [1, 2], "pagination": {"has_more": true, "total": 9}}));
        assert_eq!((page.rows.len(), page.more, page.total), (2, true, 9));
        assert!(found(json!("x")).rows.is_empty());
        assert_eq!(ids(&json!(["a", {"id": "b"}, 3, ""])), ["a", "b"]);
    }
}
