//! Pastes, PURLs and statuses of an omg.lol address.
//!
//! The service has no "create only" request: a paste or PURL with a known name is replaced. So the
//! name is looked up first and the user is asked. Changes are sent once and never repeated.
use crate::kit::{self, text, After, App, Fact, Fault, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui, web,
    web::{Body, Reply, Request},
};

const SERVICE: &str = "omg.lol";
const API: &str = "https://api.omg.lol";
const KEYS: (&str, &str) = ("Open omg.lol Account", "https://home.omg.lol/account");
/// Names and categories of all emoji, in the version that the original contains.
const EMOJI: &str = "https://cdn.jsdelivr.net/npm/unicode-emoji@2.5.0/unicode-emoji.js";
/// Part of a paste that the panel shows. Copying gives all of it.
const PREVIEW: usize = 8_000;

struct Omg<'a> {
    key: &'a str,
    /// The omg.lol address that all requests are about.
    name: String,
}

/// Addresses become part of a host name.
fn address_name(raw: &str) -> Option<String> {
    let name = raw.trim().trim_start_matches('@').trim_end_matches(".omg.lol").to_ascii_lowercase();
    (!name.is_empty() && name.len() <= 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))).then_some(name)
}

/// The address that was registered first. The time may be a number or a text.
fn earliest(addresses: &Value) -> Option<String> {
    let time = |one: &Value| {
        let time = &one["registration"]["unix_epoch_time"];
        time.as_i64().or_else(|| time.as_str()?.parse().ok()).unwrap_or(i64::MAX)
    };
    kit::array(addresses).iter().filter_map(|one| Some((time(one), address_name(text(one, "address"))?))).min_by_key(|(time, _)| *time).map(|(_, name)| name)
}

/// The useful part of an answer, or what went wrong. The service explains refusals in words.
fn judge(reply: &Reply) -> Result<Value, Fault> {
    let answer = reply.json().unwrap_or_default();
    if reply.status == 401 {
        return Err(Fault::setup("API Key Not Accepted", "omg.lol did not accept the API key in the extension settings.").link(KEYS.0, KEYS.1));
    }
    if !reply.ok() || answer["request"]["success"] == false {
        let known = kit::refused(reply.status, SERVICE);
        let said = kit::show(&answer["response"]["message"]);
        return Err(if said.is_empty() || said.contains('<') || matches!(reply.status, 429 | 500..=599) { known } else { Fault { message: said, ..known } });
    }
    if answer["response"].is_object() { Ok(answer["response"].clone()) } else { Err(kit::unreadable(SERVICE)) }
}

impl<'a> Omg<'a> {
    async fn open(preferences: &'a Value) -> Result<Self, Fault> {
        let missing = || Fault::setup("API Key Needed", "Copy the API key from your omg.lol account page into the extension settings.").link(KEYS.0, KEYS.1);
        let key = kit::setting(preferences, "apiKey").filter(|key| kit::printable(key)).ok_or_else(missing)?;
        if let Some(raw) = kit::setting(preferences, "username") {
            let wrong = || Fault::setup("Address Not Valid", "The omg.lol address in the extension settings may contain only letters, digits and hyphens.");
            return Ok(Self { key, name: address_name(raw).ok_or_else(wrong)? });
        }
        let url = format!("{API}/account/list/addresses");
        let reply = kit::read(|| Request::get(url.as_str()).bearer(key)).await?;
        // This answer is a list, or an object with numbers as names.
        let answer = reply.json().unwrap_or_default();
        let list = match &answer["response"] {
            Value::Object(entries) => entries.values().filter(|entry| entry.is_object()).cloned().collect(),
            other => other.clone(),
        };
        if let Some(name) = earliest(&list).filter(|_| reply.ok()) {
            return Ok(Self { key, name });
        }
        judge(&reply)?;
        Err(Fault::setup("No Address Found", "Your omg.lol account has no address. Write the one you want to use into the extension settings.").link(KEYS.0, KEYS.1))
    }

    fn url(&self, path: &str) -> String {
        format!("{API}/address/{}/{path}", self.name)
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let url = self.url(path);
        judge(&kit::read(|| Request::get(url.as_str()).bearer(self.key).limit(16 * 1024 * 1024)).await?)
    }

    async fn change(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let mut request = Request::new(method, self.url(path)).bearer(self.key).timeout(20);
        if let Some(body) = body {
            request = request.body(Body::Json(body));
        }
        let unsure = |error| Fault::titled("No Answer", format!("{error}. Look at your omg.lol account before you try again."));
        judge(&request.send().await.map_err(unsure)?)
    }

    /// Whether a paste or PURL of this name may be written: it is new, or the user agrees.
    async fn may_write(&self, ctx: &ExtensionContext, path: &str, kind: &str, name: &str) -> Result<bool, Fault> {
        match self.get(path).await {
            Err(fault) if fault.status == 404 => Ok(true),
            Err(fault) => Err(fault),
            Ok(_) => {
                let question = format!("There is already a {kind} called \"{name}\". Its content will be lost.");
                Ok(kit::confirm(ctx, &format!("Replace this {kind}?"), &question, "Replace").await?)
            }
        }
    }
}

fn paste_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) && !name.bytes().all(|b| b == b'.')
}

/// Whether the text contains something like example.org, with or without https://.
fn looks_like_a_link(raw: &str) -> bool {
    let rest = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let ending = |(name, ending): (&str, &str)| !name.is_empty() && ending.chars().next().is_some_and(char::is_alphanumeric);
    !raw.contains(char::is_whitespace) && host.rsplit_once('.').is_some_and(ending)
}

/// The emoji of the data file as (emoji, name, category).
fn emoji_list(source: &str) -> Option<Value> {
    let start = source.find('{')?;
    let data = source.get(start..)?.trim().trim_end_matches(';');
    let data: Value = serde_json::from_str(data).ok()?;
    let rows: Vec<Value> = kit::array(&data["emojis"])
        .iter()
        .filter(|one| one["emoji"].is_string() && one["category"].is_string())
        .map(|one| json!([kit::show(&one["emoji"]), kit::show(&one["description"]), kit::show(&one["category"])]))
        .collect();
    (!rows.is_empty()).then(|| rows.into())
}

/// The list from the private file or the web. The form also works without it.
async fn emoji(ctx: &ExtensionContext) -> Value {
    let saved = sdk::read_store(ctx, "emoji").await.unwrap_or_default();
    if saved["rows"].is_array() {
        return saved["rows"].clone();
    }
    let reply = kit::read(|| Request::get(EMOJI).limit(4 * 1024 * 1024)).await;
    let Some(rows) = reply.ok().filter(Reply::ok).and_then(|reply| emoji_list(&reply.text())) else { return Value::Null };
    let kept = json!({"rows": rows});
    // Without the saved copy the list is only fetched again.
    let _ = sdk::update_store(ctx, "emoji", move |store: &mut Value| {
        *store = kept;
        Ok(())
    })
    .await;
    rows
}

fn category(name: &str) -> &str {
    match name {
        "face-emotion" => "Smileys & Emotion",
        "symbols" => "Symbols",
        "person-people" => "People & Body",
        "animals-nature" => "Animals & Nature",
        "food-drink" => "Food & Drink",
        "travel-places" => "Travel & Places",
        "objects" => "Objects",
        "activities-events" => "Activities",
        "flags" => "Flags",
        other => other,
    }
}

fn emoji_field(screen: &Value) -> Value {
    let option = |value: &Value, title: String| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
    let mut groups: Vec<(&str, Vec<Value>)> = vec![];
    for one in kit::array(&screen["emoji"]) {
        let title = category(one[2].as_str().unwrap_or_default());
        let entry = option(&one[0], format!("{} {}", kit::show(&one[0]), kit::show(&one[1])));
        match groups.iter_mut().find(|(known, _)| *known == title) {
            Some((_, group)) => group.push(entry),
            None => groups.push((title, vec![entry])),
        }
    }
    let mut children = vec![option(&json!(""), "✨ Default Emoji".into())];
    children.extend(groups.into_iter().map(|(title, rows)| ui::node("Form.Dropdown.Section", json!({"title": title}), rows)));
    let mut field = kit::field("Dropdown", "emoji", "Emoji", screen, json!(""), json!({}));
    field["children"] = children.into();
    field
}

struct Lists;

impl App for Lists {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        match command {
            "view-pastebin" => json!({"kind": "pastebin", "search": "here"}),
            "view-purls" => json!({"kind": "purls", "search": "here"}),
            "view-statuses" => json!({"kind": "statuses", "search": "here"}),
            _ => json!({"kind": command}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if kind == "create-status" {
            screen["emoji"] = emoji(ctx).await;
        }
        if !matches!(kind.as_str(), "pastebin" | "purls" | "statuses") {
            return Ok(());
        }
        let omg = Omg::open(&payload["preferences"]).await?;
        let found = omg.get(&kind).await.or_else(|fault| {
            // An address without any statuses is "not found".
            if fault.status == 404 && kind == "statuses" { Ok(json!({"statuses": []})) } else { Err(fault) }
        })?;
        screen["rows"] = kit::rows(&found[&kind], SERVICE)?.into();
        screen["name"] = json!(omg.name);
        Ok(())
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let preferences = &payload["preferences"];
        match verb {
            "delete" => {
                let (kind, name) = (text(screen, "kind"), text(&data, "name"));
                let (path, what) = match kind {
                    "pastebin" => ("pastebin", "paste"),
                    "purls" => ("purl", "PURL"),
                    _ => ("statuses", "status"),
                };
                if name.is_empty() || name.bytes().all(|b| b == b'.') {
                    return Err(Fault::titled("Cannot Delete", "This entry has no usable name. Delete it on omg.lol."));
                }
                let question = format!("\"{}\" will be gone for good.", ui::clean_line(text(&data, "title"), 200));
                if !kit::confirm(ctx, &format!("Delete this {what}?"), &question, "Delete").await? {
                    return Ok(After::Stay);
                }
                let omg = Omg::open(preferences).await?;
                omg.change(Method::DELETE, &format!("{path}/{}", sdk::encode_component(name)), None).await?;
                Ok(After::Changed(format!("The {what} was deleted")))
            }
            "create" => create(ctx, payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "create-paste" => {
                let fields = vec![
                    kit::field("TextField", "title", "Title", screen, json!(""), json!({"info": "Part of the address of the paste: letters, digits, dashes, underscores and dots."})),
                    kit::field("TextArea", "content", "Content", screen, json!(""), json!({"info": "The text of the paste."})),
                    kit::field("Checkbox", "listed", "", screen, json!(false), json!({"label": "Listed", "info": "Show it in your public pastebin. Without this, everybody who knows the title can still read it."})),
                ];
                ("Create Paste".into(), kit::form(fields, vec![view.submit("Create", "create", Value::Null)]))
            }
            "create-purl" => {
                let fields = vec![
                    kit::field("TextField", "name", "Name", screen, json!(""), json!({"info": "Part of the address of the PURL."})),
                    kit::field("TextField", "url", "URL", screen, json!(""), json!({"info": "Where the PURL leads to."})),
                    kit::field("Checkbox", "listed", "", screen, json!(false), json!({"label": "Listed", "info": "Show it among your public PURLs. Without this, everybody who knows the name can still use it."})),
                ];
                ("Create PURL".into(), kit::form(fields, vec![view.submit("Create", "create", Value::Null)]))
            }
            "create-status" => {
                let mut fields = vec![
                    emoji_field(screen),
                    kit::field("TextField", "content", "Status", screen, json!(""), json!({"info": "What you want to say."})),
                    kit::field("Checkbox", "skip", "", screen, json!(true), json!({"label": "Post to Mastodon", "info": "Also post it to the Mastodon account that is connected to omg.lol."})),
                ];
                let mut actions = vec![view.submit("Create", "create", Value::Null)];
                if !screen["emoji"].is_array() {
                    fields.insert(1, kit::describe("", "The list of emoji could not be loaded. Refresh to try again, or start the status with an emoji of your own."));
                    actions.push(kit::refresh(view));
                }
                ("Create a New Status".into(), kit::form(fields, actions))
            }
            kind => rows(kind, screen, view),
        }
    }
}

/// Everything the entry says, for the search and as a title.
fn title_of(kind: &str, one: &Value) -> String {
    match kind {
        "pastebin" => kit::show(&one["title"]),
        "purls" => kit::show(&one["name"]),
        _ => format!("{} {}", kit::show(&one["emoji"]), kit::show(&one["content"])).trim().to_owned(),
    }
}

fn rows(kind: &str, screen: &Value, view: &mut View) -> (String, Value) {
    let (page, none) = match kind {
        "pastebin" => ("Pastebin", "No pastes in your pastebin!"),
        "purls" => ("PURLs", "No PURLs!"),
        _ => ("Statuses", "No statuses!"),
    };
    let name = text(screen, "name");
    let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), |one| format!("{} {}", title_of(kind, one), kit::show(&one["url"])));
    let mut rows = vec![];
    for (index, one) in found.into_iter().enumerate() {
        let title = title_of(kind, one);
        let listed = if one["listed"] == 1 || one["listed"] == true || one["listed"] == "1" { "yes" } else { "no" };
        let entry = kit::show(&one[match kind {
            "pastebin" => "title",
            "purls" => "name",
            _ => "id",
        }]);
        let part = sdk::encode_component(&entry);
        let mut actions = vec![];
        let (symbol, body, facts) = match kind {
            "pastebin" => {
                let (content, url) = (text(one, "content"), format!("https://{name}.paste.lol/{part}"));
                actions.push(kit::copy(view, "Copy to Clipboard", content, "Paste copied"));
                actions.push(kit::copy(view, "Copy URL to Clipboard", &url, "URL copied"));
                kit::shortcut(view, &["cmd", "shift"], "c");
                let facts = vec![Fact::Label("Title", entry.clone()), Fact::Label("URL", url), Fact::Label("Listed", listed.into())];
                ("textdocument", kit::code_block("", &ui::bounded(content, PREVIEW)), facts)
            }
            "purls" => {
                let target = kit::show(&one["url"]);
                actions.push(kit::copy(view, "Copy to Clipboard", &format!("https://{name}.url.lol/{part}"), "PURL copied"));
                // Targets may have been saved without https://.
                let link = web::safe_link(&target).or_else(|| web::safe_link(&format!("https://{target}")));
                actions.extend(link.map(|link| kit::open(view, "Open in Browser", &link)));
                let counter = kit::show(&one["counter"]);
                let facts = vec![
                    Fact::Label("Name", entry.clone()),
                    Fact::Label("URL", target),
                    Fact::Label("Counter", if counter.is_empty() { "0".into() } else { counter }),
                    Fact::Label("Listed", listed.into()),
                ];
                ("link", String::new(), facts)
            }
            _ => {
                actions.push(kit::copy(view, "Copy to Clipboard", &title, "Status copied"));
                actions.push(kit::open(view, "Open in Browser", &format!("https://{name}.status.lol/{part}")));
                ("person", String::new(), vec![])
            }
        };
        actions.push(view.action("Delete", "delete", json!({"name": entry, "title": title})));
        kit::shortcut(view, &["ctrl"], "x");
        actions.push(kit::refresh(view));
        let mut row = Row { id: &format!("{index} {entry}"), title: &title, icon: kit::icon(symbol, "blue"), actions, ..Row::default() }.build();
        if kind != "statuses" {
            kit::aside(&mut row, &body, facts);
        }
        rows.push(row);
    }
    let detailed = !rows.is_empty() && kind != "statuses";
    if rows.is_empty() {
        let refresh = kit::refresh(view);
        let none = if kit::array(&screen["rows"]).is_empty() { none } else { "Nothing Found" };
        rows.push(kit::nothing(none, "", &[refresh]));
    }
    (format!("{page} of {name}"), kit::list(rows, kit::also(kit::props(screen, "Search...", more), "isShowingDetail", detailed)))
}

/// Sends one of the three forms.
async fn create(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let kind = text(screen, "kind").to_owned();
    let mut errors = vec![];
    let [title, name, url] = ["title", "name", "url"].map(|field| kit::typed(payload, field));
    let content = kit::typed_text(payload, "content");
    match kind.as_str() {
        "create-paste" => {
            if title.is_empty() {
                errors.push(("title", "Title is required".to_owned()));
            } else if !paste_name(&title) {
                errors.push(("title", "Use only A-Z, a-z, 0-9, -, _ and .".to_owned()));
            }
            if content.is_empty() {
                errors.push(("content", "Content is required".to_owned()));
            }
        }
        "create-purl" => {
            if name.is_empty() || name.bytes().all(|b| b == b'.') {
                errors.push(("name", "Name is required".to_owned()));
            }
            if url.is_empty() {
                errors.push(("url", "URL is required".to_owned()));
            } else if !looks_like_a_link(&url) {
                errors.push(("url", "Must be a valid URL".to_owned()));
            }
        }
        _ if content.is_empty() => errors.push(("content", "Status is required".to_owned())),
        _ => {}
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::keep_typed(screen, payload);
    let omg = Omg::open(&payload["preferences"]).await?;
    let said = match kind.as_str() {
        "create-paste" => {
            if !omg.may_write(ctx, &format!("pastebin/{title}"), "paste", &title).await? {
                return Ok(After::Stay);
            }
            let listed = kit::ticked(payload, "listed").then_some("on");
            let made = omg.change(Method::POST, "pastebin", Some(json!({"title": title, "content": content, "listed": listed}))).await?;
            kit::copied(ctx, "Paste created", &paste_link(&omg.name, &made, &title)).await
        }
        "create-purl" => {
            let part = sdk::encode_component(&name);
            if !omg.may_write(ctx, &format!("purl/{part}"), "PURL", &name).await? {
                return Ok(After::Stay);
            }
            let made = omg.change(Method::POST, "purl", Some(json!({"name": name, "url": url, "listed": kit::ticked(payload, "listed")}))).await?;
            let made = kit::show(&made["name"]);
            let part = if made.is_empty() { part } else { sdk::encode_component(&made) };
            kit::copied(ctx, "PURL created", &format!("https://{}.url.lol/{part}", omg.name)).await
        }
        _ => {
            let emoji = Some(kit::typed(payload, "emoji")).filter(|emoji| !emoji.is_empty());
            let body = json!({"emoji": emoji, "content": content, "skip_mastodon_post": !kit::ticked(payload, "skip")});
            let made = omg.change(Method::POST, "statuses", Some(body)).await?;
            match web::safe_link(text(&made, "url")) {
                Some(link) => kit::copied(ctx, "Status posted", &link).await,
                None => "Status posted".into(),
            }
        }
    };
    Ok(After::Left(said))
}

/// The service may write the title in its own way.
fn paste_link(name: &str, made: &Value, title: &str) -> String {
    let made = kit::show(&made["title"]);
    format!("https://paste.lol/{name}/{}", sdk::encode_component(if made.is_empty() { title } else { &made }))
}

/// Puts the text of the clipboard into a paste with a random title.
async fn from_clipboard(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let omg = Omg::open(&payload["preferences"]).await?;
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
    let content = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default();
    if content.trim().is_empty() {
        return Err("The clipboard holds no text".into());
    }
    let title = kit::random_text("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789", 6)?;
    let made = omg.change(Method::POST, "pastebin", Some(json!({"title": title, "content": content}))).await?;
    Ok(sdk::no_view(&kit::copied(ctx, "Paste created", &paste_link(&omg.name, &made, &title)).await))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "create-paste-clipboard" {
        return if op == "extension:run-command" { from_clipboard(ctx, payload).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&Lists, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_links_are_checked() {
        assert!(["a.b-c_1", "A"].iter().all(|name| paste_name(name)) && ["", "..", "a/b", "мост", "a b"].iter().all(|name| !paste_name(name)));
        assert_eq!([address_name("@Some-One"), address_name("some.omg.lol"), address_name("a/b"), address_name("")], [Some("some-one".into()), Some("some".into()), None, None]);
        assert!(["https://e.org/x?a=1", "e.org", "http://sub.e.org:8080/", "мост.рф"].iter().all(|raw| looks_like_a_link(raw)));
        assert!(["", "word", "https://", "a b.org", "e.", ".org/x"].iter().all(|raw| !looks_like_a_link(raw)));
    }

    #[test]
    fn the_first_address_is_used() {
        let list = json!([{"address": "late", "registration": {"unix_epoch_time": 20}}, {"address": "early", "registration": {"unix_epoch_time": "10"}}, {"address": "odd"}, 5]);
        assert_eq!(earliest(&list), Some("early".into()));
        assert_eq!([earliest(&json!([])), earliest(&json!({"a": 1})), earliest(&Value::Null)], [None, None, None]);
    }

    #[test]
    fn refusals_are_explained() {
        let reply = |status, body: Value| Reply { status, headers: Default::default(), body: body.to_string().into_bytes() };
        let fault = judge(&reply(400, json!({"request": {"success": false}, "response": {"message": "Name taken"}}))).unwrap_err();
        assert_eq!((fault.message.as_str(), fault.status), ("Name taken", 400));
        assert!(judge(&reply(401, json!({}))).unwrap_err().settings && judge(&reply(200, json!([1]))).is_err());
        assert!(!judge(&reply(404, json!({"response": {"message": "<b>x</b>"}}))).unwrap_err().message.contains('<'));
        assert_eq!(judge(&reply(200, json!({"request": {"success": true}, "response": {"a": 1}}))), Ok(json!({"a": 1})));
    }

    #[test]
    fn the_emoji_file_is_read_as_data() {
        let source = "export default {\"components\":[],\"emojis\":[{\"emoji\":\"😀\",\"description\":\"grinning face\",\"category\":\"face-emotion\"},{\"emoji\":5}]};\n";
        assert_eq!(emoji_list(source), Some(json!([["😀", "grinning face", "face-emotion"]])));
        assert!(["", "export default", "export default {", "export default {\"emojis\":[]};"].iter().all(|bad| emoji_list(bad).is_none()));
    }
}
