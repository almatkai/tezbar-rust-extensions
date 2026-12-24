//! Small helpers shared by the ten extensions of this lane.
use serde_json::{json, Value};
use std::hash::{Hash, Hasher};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::{Reply, Request},
};

/// Action ids that stay the same when a view is rendered again. A streaming answer replaces
/// the view several times a second, and a click on "Stop" must still find its target.
fn stable(verb: &str, data: &Value) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    verb.hash(&mut hasher);
    data.to_string().hash(&mut hasher);
    format!("{verb}-{:016x}", hasher.finish())
}

pub trait Panel {
    fn hook(&mut self, verb: &str, data: impl Into<Value>) -> String;
    fn button(&mut self, kind: &str, title: &str, verb: &str, data: Value) -> String;

    fn act(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        self.button("action", title, verb, data.into())
    }

    /// An action that sends the current form values.
    fn send(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        self.button("submit-form", title, verb, data.into())
    }
}

impl Panel for View {
    fn hook(&mut self, verb: &str, data: impl Into<Value>) -> String {
        let data = data.into();
        let id = stable(verb, &data);
        self.routes.insert(id.clone(), json!({"verb": verb, "data": data}));
        id
    }

    fn button(&mut self, kind: &str, title: &str, verb: &str, data: Value) -> String {
        let id = stable(verb, &data);
        if !self.routes.contains_key(&id) {
            self.actions.push(json!({"kind": kind, "id": id, "title": title}));
            self.routes.insert(id.clone(), json!({"verb": verb, "data": data}));
        }
        id
    }
}

/// A search-bar dropdown with sections of `(value, title)`.
pub fn dropdown(
    view: &mut View,
    tooltip: &str,
    selected: &str,
    verb: &str,
    sections: &[(&str, Vec<(String, String)>)],
) -> Value {
    let id = view.hook(verb, Value::Null);
    let groups = sections
        .iter()
        .filter(|(_, options)| !options.is_empty())
        .map(|(title, options)| {
            let items = options
                .iter()
                .map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
                .collect();
            ui::node("List.Dropdown.Section", json!({"title": title}), items)
        })
        .collect();
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": selected, "actionId": id}), groups)
}

pub fn show(view: View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// A full-screen message, for example a failure with a way out.
pub fn message(view: View, state: &mut Value, title: &str, body: &str, actions: Vec<String>) -> Value {
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(body));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    show(view, state, title, root)
}

/// The screen for settings that are not filled in, or `None` when all are there. A key goes into
/// a request header, so only visible ASCII characters are possible.
pub fn missing(payload: &Value, state: &mut Value, service: &str, wanted: &[(&str, &str)], hint: &str) -> Option<Value> {
    let usable = |name: &str| {
        let value = preference(payload, name);
        !value.is_empty() && value.bytes().all(|b| b.is_ascii_graphic())
    };
    let (name, label) = wanted.iter().find(|(name, _)| !usable(name))?;
    let title = match preference(payload, name).is_empty() {
        true => format!("{service} needs your {label}"),
        false => format!("The {label} in the settings contains characters it cannot have"),
    };
    let mut view = View::default();
    let actions = vec![view.act("Open Settings", "settings", Value::Null), view.act("Try Again", "refresh", Value::Null)];
    Some(message(view, state, &title, hint, actions))
}

/// A list that could not be loaded. "Refresh" sends the verb `refresh`.
pub fn trouble(state: &mut Value, title: &str, headline: &str, reason: &str, back: bool) -> Value {
    let mut view = View::default();
    let actions = vec![view.act("Refresh", "refresh", Value::Null), view.act("Open Settings", "settings", Value::Null)];
    let mut props = json!({"actionIds": actions});
    if back {
        props["backActionId"] = json!(view.hook("back", Value::Null));
    }
    let root = ui::node("List", props, vec![ui::empty("List.EmptyView", headline, reason, &actions)]);
    show(view, state, title, root)
}

/// Adds a status line to a view.
pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    let style = if success { "success" } else { "failure" };
    reply["effects"] = json!([{"kind": "toast", "style": style, "title": text, "message": ""}]);
    reply
}

pub async fn settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open its settings")?;
    Ok(sdk::unchanged())
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, body: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": title, "message": title, "detail": body,
        "buttons": ["Cancel", button], "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply == true || reply["response"] == 1 || reply["confirmed"] == true)
}

/// Sends a request. The service's own words are kept when they say more than the status does,
/// but never with a secret in them.
pub async fn call(request: Request, secrets: &[&str]) -> CoreResult {
    read(request.timeout(20).send().await?, secrets)
}

pub fn read(reply: Reply, secrets: &[&str]) -> CoreResult {
    if matches!(reply.status, 400 | 402 | 403 | 405..=428) {
        let said = said(&reply.json().unwrap_or_default(), secrets);
        if !said.is_empty() {
            return Err(format!("The service refused the request (HTTP {}): {said}", reply.status));
        }
    }
    let reply = reply.success()?;
    if reply.body.iter().all(u8::is_ascii_whitespace) { Ok(Value::Null) } else { reply.json() }
}

/// The error message in a response body, in any of the usual places.
pub fn said(body: &Value, secrets: &[&str]) -> String {
    let places = [&body["error"]["message"], &body["errors"][0]["message"], &body["message"], &body["error"]];
    let text = places.iter().find_map(|v| v.as_str()).unwrap_or_default();
    let mut text = ui::clean_line(text, 300);
    for secret in secrets.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        text = text.replace(secret, "[hidden]");
    }
    text
}

/// An id that is safe as one part of an address.
pub fn segment(id: &str) -> Result<&str, String> {
    let id = id.trim();
    let known = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':');
    let valid = (1..=300).contains(&id.len()) && id.bytes().all(known) && !id.bytes().all(|b| b == b'.');
    if valid { Ok(id) } else { Err("This id has characters it cannot have".into()) }
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Cuts at a character boundary and marks the cut.
pub fn clip(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.to_owned();
    }
    let end = (0..=bytes).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    format!("{}…", &text[..end])
}

/// A code block that text containing backticks cannot close.
pub fn fenced(language: &str, text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{text}\n{fence}")
}

/// Markdown written by a model. Remote images become plain text, outside code, so that an answer
/// cannot make Tezbar load an address.
pub fn answer_markdown(text: &str) -> String {
    let (mut out, mut fence) = (String::with_capacity(text.len()), None::<String>);
    for line in text.split_inclusive('\n') {
        let bare = line.trim_start();
        let mark = bare.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run: String = bare.chars().take_while(|c| Some(*c) == mark).collect();
        if let Some(open) = &fence {
            if run.starts_with(open.as_str()) && bare[run.len()..].trim().is_empty() {
                fence = None;
            }
            out.push_str(line);
        } else if run.len() >= 3 {
            fence = Some(run);
            out.push_str(line);
        } else {
            for (i, piece) in line.split('`').enumerate() {
                if i > 0 {
                    out.push('`');
                }
                if i % 2 == 0 {
                    out.push_str(&piece.replace("![", "!\\[").replace("<img", "&lt;img").replace("<IMG", "&lt;IMG"));
                } else {
                    out.push_str(piece);
                }
            }
        }
    }
    out
}

/// The text of a form field, or of a dropdown callback with the name `value`.
pub fn field<'a>(payload: &'a Value, name: &str) -> &'a str {
    ui::text(&payload["formValues"], name)
}

pub fn preference(payload: &Value, name: &str) -> String {
    ui::text(&payload["preferences"], name).trim().to_owned()
}

/// A number that some services send as text.
pub fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n| n.is_finite())
}

/// `$1.50`, `$0.0123`: two decimals, or up to four when they matter.
pub fn money(amount: f64) -> String {
    let four = format!("{:.4}", amount.abs());
    let cut = four.strip_suffix("00").unwrap_or(four.strip_suffix('0').unwrap_or(&four));
    let sign = if amount < 0.0 && cut.bytes().any(|b| (b'1'..=b'9').contains(&b)) { "-" } else { "" };
    format!("{sign}${cut}")
}

/// Local time from an RFC 3339 text or from seconds or milliseconds since 1970.
pub fn local_time(value: &Value) -> Option<String> {
    let format = |t: chrono::DateTime<chrono::Utc>| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string();
    if let Some(time) = value.as_str().and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw.trim()).ok()) {
        return Some(format(time.to_utc()));
    }
    let seconds = number(value).filter(|n| *n > 0.0)?;
    let millis = if seconds < 1e11 { seconds * 1000.0 } else { seconds };
    chrono::DateTime::from_timestamp_millis(millis as i64).map(format)
}

/// One row of a metadata panel. `kind` is "Detail" or "List.Item.Detail".
pub fn label(kind: &str, title: &str, text: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![])
}

pub fn separator(kind: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Separator"), json!({}), vec![])
}

pub fn metadata(kind: &str, rows: Vec<Value>) -> Value {
    ui::node(&format!("{kind}.Metadata"), json!({}), rows)
}

/// The panel beside a list row.
pub fn panel(row: &mut Value, markdown: &str, rows: Vec<Value>) {
    let props = if markdown.is_empty() { json!({}) } else { json!({"markdown": markdown}) };
    let mut detail = ui::node("List.Item.Detail", props, vec![]);
    if !rows.is_empty() {
        detail["metadata"] = metadata("List.Item.Detail", rows);
    }
    row["children"] = json!([detail]);
}

pub fn accessories(row: &mut Value, texts: &[&str]) {
    let shown: Vec<Value> = texts.iter().filter(|t| !t.is_empty()).map(|t| json!({"text": t})).collect();
    row["props"]["accessories"] = json!(shown);
}

/// Letters and digits only, so that "gpt 5" is found in "GPT-5".
pub fn flat(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

pub fn plural(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

/// `count` for the state of a session.
pub fn size(value: &Value, default: usize) -> usize {
    value.as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: &str) -> Reply {
        Reply { status, headers: Default::default(), body: body.as_bytes().to_vec() }
    }

    #[test]
    fn ids_survive_a_new_render_and_never_repeat() {
        let render = || {
            let mut view = View::default();
            let first = view.act("Stop", "stop", 7);
            view.act("Stop", "stop", 7);
            view.act("Stop", "stop", 8);
            assert_eq!(view.actions.len(), 2);
            first
        };
        assert_eq!(render(), render());
    }

    #[test]
    fn cutting_respects_characters() {
        assert_eq!(clip("Привет", 5), "Пр…");
        assert_eq!(clip("👋👋", 3), "…");
        assert_eq!(clip("", 0), "");
    }

    #[test]
    fn errors_use_the_words_of_the_service_without_secrets() {
        let text = read(reply(400, r#"{"error":{"message":"Bad key sk-1 here"}}"#), &["sk-1"]).unwrap_err();
        assert!(text.contains("Bad key [hidden] here"), "{text}");
        assert!(read(reply(422, r#"{"message":"No"}"#), &[]).unwrap_err().ends_with("No"));
        assert!(read(reply(401, r#"{"message":"No"}"#), &[]).unwrap_err().contains("credentials"));
        assert!(read(reply(400, "<html>"), &[]).unwrap_err().contains("400"));
        assert!(read(reply(200, "<html>"), &[]).unwrap_err().contains("JSON"));
        assert_eq!(read(reply(204, " "), &[]), Ok(Value::Null));
    }

    #[test]
    fn ids_cannot_leave_their_place_in_an_address() {
        for bad in ["", "..", ".", "a/b", "a?b", "a b", "ю", "%2e"] {
            assert!(segment(bad).is_err(), "{bad}");
        }
        assert_eq!(segment(" a-B_1.2 "), Ok("a-B_1.2"));
    }

    #[test]
    fn money_and_numbers() {
        assert_eq!(money(12.0), "$12.00");
        assert_eq!(money(0.0123), "$0.0123");
        assert_eq!(money(0.125), "$0.125");
        assert_eq!(money(-1.5), "-$1.50");
        assert_eq!(money(-0.000001), "$0.00");
        assert_eq!((number(&json!("42")), number(&json!(4.5)), number(&json!("x"))), (Some(42.0), Some(4.5), None));
    }

    #[test]
    fn times_in_every_form_are_the_same() {
        let time = local_time(&json!("2026-01-02T03:04:05Z")).unwrap();
        for same in [json!(1_767_323_045), json!("1767323045"), json!(1_767_323_045_000_u64)] {
            assert_eq!(local_time(&same).as_deref(), Some(time.as_str()));
        }
        for bad in [json!(null), json!("soon"), json!(0), json!(1e300)] {
            assert_eq!(local_time(&bad), None, "{bad}");
        }
    }

    #[test]
    fn remote_images_are_text_but_code_is_untouched() {
        let shown = answer_markdown("![x](https://a.b/c)\n`![y]` ok\n```rust\nvec![1];\n```\n![z](u)");
        assert!(shown.starts_with("!\\[x]") && shown.ends_with("!\\[z](u)"), "{shown}");
        assert!(shown.contains("`![y]`") && shown.contains("vec![1];"), "{shown}");
        assert!(fenced("json", "a ```` b").starts_with("`````json\n"));
    }
}