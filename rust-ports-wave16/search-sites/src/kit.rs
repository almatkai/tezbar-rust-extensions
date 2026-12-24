//! What the extensions of this lane share: rows, forms, fault screens and common actions.
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub const RUN: &str = "extension:run-command";
pub const ACT: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
/// The next letter cancels a search that still waits, so a word typed at once is one request.
const TYPING_PAUSE: Duration = Duration::from_millis(280);

pub async fn typing_pause() {
    tokio::time::sleep(TYPING_PAUSE).await;
}

/// What is in the search field, as one line. The limit keeps every search address short enough
/// to open, also when each letter takes several bytes.
pub fn searched_text(payload: &Value) -> String {
    ui::clean_line(ui::text(payload, "searchText"), 900)
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// A problem the user can act on. With `settings` the fix is in the extension settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub message: String,
    pub settings: bool,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { message, settings: false }
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl Fault {
    pub fn setup(message: &str) -> Self {
        Self { message: message.into(), settings: true }
    }

    pub fn json(&self) -> Value {
        json!({"message": self.message, "settings": self.settings})
    }
}

/// Keeps the outcome of a request in the state: the data in `state[key]`, or the fault.
pub fn keep(state: &mut Value, key: &str, result: Result<Value, Fault>) {
    match result {
        Ok(data) => {
            state[key] = data;
            state["fault"] = Value::Null;
        }
        Err(fault) => {
            state[key] = Value::Null;
            state["fault"] = fault.json();
        }
    }
}

/// The actions that go with a fault. The first one is the most useful.
pub fn fault_actions(view: &mut ui::View, fault: &Value) -> Vec<String> {
    let mut ids = vec![refresh(view)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    ids
}

/// A failed list keeps its search field, so that the text can be changed as well.
pub fn fault_list(view: &mut ui::View, title: &str, fault: &Value) -> Value {
    let ids = fault_actions(view, fault);
    ui::empty("List.EmptyView", title, ui::text(fault, "message"), &ids)
}

pub fn page(markdown: &str, actions: Vec<String>) -> Value {
    ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![])
}

pub fn fault_page(title: &str, fault: &Value, actions: Vec<String>) -> Value {
    let reason = ui::escape_markdown(ui::text(fault, "message"));
    page(&format!("# {title}\n\n{reason}"), actions)
}

pub fn finish(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(text, "", success)["effects"].take();
    reply
}

/// The properties of a list or grid whose rows this extension picks itself.
pub fn own_search(placeholder: &str, typed: &str) -> Value {
    json!({
        "searchBarPlaceholder": placeholder, "searchText": typed,
        "__hasServerSearch": true, "filtering": false,
    })
}

pub fn refresh(view: &mut ui::View) -> String {
    view.action("Refresh", "refresh", Value::Null)
}

/// An action that removes something.
pub fn danger(view: &mut ui::View, title: &str, verb: &str, data: impl Into<Value>) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    id
}

pub fn row(id: &str, icon: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    let title = ui::clean_line(title, 900);
    let title = if title.is_empty() { "Untitled" } else { &title };
    let mut item = ui::list_item(id, title, &ui::clean_line(subtitle, 300), None, actions);
    item["props"]["icon"] = json!(icon);
    item
}

pub fn note(item: &mut Value, text: &str) {
    if !text.is_empty() {
        item["props"]["accessories"] = json!([{"text": ui::clean_line(text, 200)}]);
    }
}

// ---------------------------------------------------------------- Forms

pub fn form(title: &str, fields: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"navigationTitle": title, "actionIds": actions}), fields)
}

pub fn text_field(kind: &str, id: &str, title: &str, hint: &str, value: &str) -> Value {
    let props = json!({"id": id, "title": title, "placeholder": hint, "defaultValue": value});
    ui::node(&format!("Form.{kind}"), props, vec![])
}

pub fn choice<'a>(id: &str, title: &str, selected: &str, options: impl Iterator<Item = (&'a str, &'a str)>) -> Value {
    let options = options
        .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": selected}), options)
}

pub fn describe(title: &str, text: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": text}), vec![])
}

pub fn separator() -> Value {
    ui::node("Form.Separator", json!({}), vec![])
}

/// A submitted text field as one line.
pub fn entered(payload: &Value, id: &str) -> String {
    ui::clean_line(ui::text(&payload["formValues"], id), 300)
}

/// The submitted choice, or `""` for a value that is not on the list.
pub fn chosen<'a>(payload: &Value, id: &str, mut options: impl Iterator<Item = &'a str>) -> &'a str {
    let value = ui::text(&payload["formValues"], id);
    options.find(|option| *option == value).unwrap_or_default()
}

/// `base?name=value&...`, leaving out empty values.
pub fn link(base: &str, fields: &[(&str, &str)]) -> String {
    let query: Vec<_> = fields
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, value)| format!("{name}={}", sdk::encode_form_query(value)))
        .collect();
    if query.is_empty() {
        base.into()
    } else {
        format!("{base}?{}", query.join("&"))
    }
}

// ---------------------------------------------------------------- Actions

/// Actions that mean the same in every extension of this lane.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let text = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied to the clipboard").await,
        "settings" => match ctx.host("host.settings.open", json!({"section": "extensions"})).await {
            Ok(reply) => ui::checked(reply, "Tezbar could not open the settings").map(|_| sdk::unchanged()),
            Err(error) => Err(error),
        },
        _ => return None,
    })
}

/// Asks before something that cannot be undone.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({
        "title": ui::clean_line(title, 300), "message": message,
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", question).await?;
    Ok(reply["response"].as_u64() == Some(1))
}

/// A key from the settings that is safe to send in a header.
pub fn key<'a>(payload: &'a Value, name: &str, missing: &str) -> Result<&'a str, Fault> {
    let key = ui::text(&payload["preferences"], name).trim();
    let fine = !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| b.is_ascii_graphic());
    if fine {
        Ok(key)
    } else {
        Err(Fault::setup(missing))
    }
}

/// JSON from a service that sometimes cuts an emoji in half, which leaves an escape such as
/// `\ud83d` without its other part. Those become U+FFFD instead of spoiling the whole answer.
pub fn lenient_json(reply: &web::Reply) -> Result<Value, String> {
    reply.json().or_else(|error| {
        let text = reply.text();
        let mut fixed = String::with_capacity(text.len());
        let mut rest = text.as_str();
        while let Some(at) = rest.find('\\') {
            fixed.push_str(&rest[..at]);
            rest = &rest[at..];
            let (used, part) = match (surrogate(rest), rest.get(6..).and_then(surrogate)) {
                (Some(0xD800..=0xDBFF), Some(0xDC00..=0xDFFF)) => (12, None),
                (Some(_), _) => (6, Some("\\ufffd")),
                _ => (1 + rest[1..].chars().next().map_or(0, char::len_utf8), None),
            };
            fixed.push_str(part.unwrap_or(&rest[..used]));
            rest = &rest[used..];
        }
        fixed.push_str(rest);
        serde_json::from_str(&fixed).map_err(|_| error)
    })
}

/// The surrogate that `\udXXX` at the start of `text` stands for.
fn surrogate(text: &str) -> Option<u32> {
    let digits = text.strip_prefix("\\u")?.get(..4)?;
    u32::from_str_radix(digits, 16).ok().filter(|code| (0xD800..=0xDFFF).contains(code))
}

#[cfg(test)]
pub fn reply(status: u16, body: &str) -> web::Reply {
    web::Reply { status, headers: Default::default(), body: body.as_bytes().to_vec() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_an_emoji_does_not_spoil_the_answer() {
        let broken = lenient_json(&reply(200, r#"["a\\\"b", "\ud83d", "\ud83d\ude00", "\udc00x", "é\n"]"#)).unwrap();
        assert_eq!(broken, json!(["a\\\"b", "\u{fffd}", "😀", "\u{fffd}x", "é\n"]));
        for bad in ["", "<html>", "[\"\\", "[\"\\ud8", "[\"\\ud83dé"] {
            assert!(lenient_json(&reply(200, bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn addresses_leave_out_empty_fields() {
        assert_eq!(link("https://a.b/s", &[("q", "a & б"), ("x", "")]), "https://a.b/s?q=a+%26+%D0%B1");
        assert_eq!(link("https://a.b/s", &[("x", "")]), "https://a.b/s");
    }

    #[test]
    fn keys_must_fit_a_header() {
        let with = |raw: &str| key(&json!({"preferences": {"k": raw}}), "k", "Set it").map(str::to_owned);
        assert_eq!(with(" abc \n"), Ok("abc".into()));
        for bad in ["", "  ", "a b", "ключ", "a\r\nX: y"] {
            assert_eq!(with(bad), Err(Fault::setup("Set it")), "{bad}");
        }
    }

    #[test]
    fn the_longest_text_still_makes_an_address_that_opens() {
        for letter in ["a", "ж", "🙂", " &"] {
            let query = searched_text(&json!({"searchText": letter.repeat(5000)}));
            let address = link("https://search.brave.com/search", &[("q", &query)]);
            assert!(web::safe_link(&address).is_some(), "{letter}: {}", address.len());
        }
    }
}
