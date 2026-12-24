//! Small helpers shared by the extensions of this lane. Most of them come from the accepted lanes
//! `ai-b` (wave 16), `ai-services-b` (wave 15) and `docs-data` (wave 14).
use serde_json::{json, Value};
use std::hash::{Hash, Hasher};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// The most text one command takes in.
pub const MAX_TEXT: usize = 200_000;

/// Action ids that stay the same when a view is rendered again. An answer replaces its view while
/// it arrives, and a click on "Stop" must still find its target.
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
        let id = self.hook(verb, data);
        if !self.actions.iter().any(|a| a["id"] == id.as_str()) {
            self.actions.push(json!({"kind": kind, "id": id, "title": title}));
        }
        id
    }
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

/// Why a key cannot be used, or the key. It goes into a request header, so only visible ASCII
/// characters are possible.
pub fn key(payload: &Value, name: &str, label: &str) -> Result<String, String> {
    let value = preference(payload, name);
    if value.is_empty() {
        return Err(format!("Add your {label} in the extension settings"));
    }
    if !value.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!("The {label} in the extension settings contains characters it cannot have"));
    }
    Ok(value)
}

/// The screen for a key that is not usable, or `None` when it is fine.
pub fn missing(payload: &Value, state: &mut Value, name: &str, label: &str, hint: &str) -> Option<Value> {
    let reason = key(payload, name, label).err()?;
    let mut view = View::default();
    let actions = vec![view.act("Open Settings", "settings", Value::Null), view.act("Try Again", "start", Value::Null)];
    Some(message(view, state, &reason, hint, actions))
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

/// The selected text, or `None` when nothing is selected.
pub async fn selection(ctx: &ExtensionContext) -> Option<String> {
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.ok()?;
    let text = said_by_host(&reply);
    (!text.trim().is_empty() && text.len() <= MAX_TEXT).then_some(text)
}

/// The text of a host reply, which is a string or an object with `text`.
pub fn said_by_host(reply: &Value) -> String {
    reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned()
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text").map(|_| ())
}

/// The error message in a response body, in any of the usual places, without the secret.
pub fn said(body: &Value, secret: &str) -> String {
    let places = [&body["error"]["message"], &body["message"], &body["detail"], &body["error"]];
    let text = places.iter().find_map(|v| v.as_str()).unwrap_or_default();
    let text = ui::clean_line(text, 300);
    if secret.is_empty() { text } else { text.replace(secret, "[hidden]") }
}

/// Adds a status line to a view.
pub fn with_notice(mut reply: Value, text: &str) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": "success", "title": text, "message": ""}]);
    reply
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The saved entries under `name`, which are made when they are missing or damaged.
pub fn entries<'a>(store: &'a mut Value, name: &str) -> Result<&'a mut Vec<Value>, String> {
    let map = store.as_object_mut().ok_or("The saved data is damaged")?;
    let slot = map.entry(name).or_insert_with(|| json!([]));
    if !slot.is_array() {
        *slot = json!([]);
    }
    slot.as_array_mut().ok_or_else(|| "The saved data is damaged".into())
}

/// Cuts at a character boundary and marks the cut.
pub fn clip(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.to_owned();
    }
    let end = (0..=bytes).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    format!("{}…", &text[..end])
}

/// Text that Markdown must show as it is, with its line breaks and indents.
pub fn plain(text: &str) -> String {
    let lines = text.lines().map(|line| {
        let body = line.trim_start();
        let indent: String = line[..line.len() - body.len()].chars().map(|c| if c == '\t' { "\u{a0}\u{a0}" } else { "\u{a0}" }).collect();
        // A row of "=" under a line would turn that line into a heading.
        let guard = if body.starts_with('=') { "\\" } else { "" };
        let end = if body.is_empty() { "" } else { "  " };
        format!("{}{guard}{}{end}", if body.is_empty() { "" } else { &indent }, ui::escape_markdown(body))
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Code inside a line of markdown, whatever backticks it contains.
pub fn code_span(text: &str) -> String {
    let text = ui::clean_line(text, 2000);
    if text.is_empty() {
        return String::new();
    }
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = if longest > 0 { " " } else { "" };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// A code block, whatever backticks it contains.
pub fn code_block(language: &str, text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{}\n{fence}", text.trim_end())
}

/// Markdown written by a model or saved by the user. Remote images become plain text, outside code,
/// so that it cannot make Tezbar load an address.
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

/// The text of a form field, or of a dropdown or live field with the name `value`.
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

/// `count` for the state of a session.
pub fn size(value: &Value, default: usize) -> usize {
    value.as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(default)
}

pub fn plural(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

/// `12,345`
pub fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// An id that no other entry has.
pub fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("{}-{}", chrono::Utc::now().timestamp_micros(), NEXT.fetch_add(1, Ordering::Relaxed))
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Local time from milliseconds since 1970.
pub fn local_time(value: &Value) -> String {
    let time = value.as_i64().and_then(chrono::DateTime::from_timestamp_millis);
    time.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// One row of a metadata panel. `kind` is "Detail" or "List.Item.Detail".
pub fn label(kind: &str, title: &str, text: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![])
}

/// The panel beside a list row.
pub fn panel(row: &mut Value, markdown: &str, rows: Vec<Value>) {
    let props = if markdown.is_empty() { json!({}) } else { json!({"markdown": markdown}) };
    let mut detail = ui::node("List.Item.Detail", props, vec![]);
    if !rows.is_empty() {
        detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), rows);
    }
    row["children"] = json!([detail]);
}

pub fn accessories(row: &mut Value, texts: &[&str]) {
    let shown: Vec<Value> = texts.iter().filter(|t| !t.is_empty()).map(|t| json!({"text": t})).collect();
    row["props"]["accessories"] = json!(shown);
}

/// A dropdown of a form, with `(value, title)` options.
pub fn choice(id: &str, title: &str, chosen: &str, options: &[(String, String)]) -> Value {
    let items = options.iter().map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": chosen}), items.collect())
}

pub fn input(kind: &str, id: &str, title: &str, value: &str, placeholder: &str) -> Value {
    ui::node(kind, json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder}), vec![])
}

pub fn hint(title: &str, text: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": text}), vec![])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_survive_a_new_render_and_never_repeat() {
        let render = || {
            let mut view = View::default();
            let first = view.act("Stop", "stop", 7);
            view.act("Stop", "stop", 7);
            view.act("Stop", "stop", 8);
            view.hook("back", Value::Null);
            view.act("Back", "back", Value::Null);
            assert_eq!(view.actions.len(), 3);
            first
        };
        assert_eq!(render(), render());
        assert_ne!(new_id(), new_id());
    }

    #[test]
    fn cutting_respects_characters() {
        assert_eq!(clip("Привет", 5), "Пр…");
        assert_eq!(clip("👋👋", 3), "…");
        assert_eq!(clip("", 0), "");
    }

    #[test]
    fn keys_must_fit_into_a_header() {
        let of = |text: &str| key(&json!({"preferences": {"k": text}}), "k", "key");
        assert_eq!(of(" abc-1 "), Ok("abc-1".into()));
        assert!(of("").unwrap_err().contains("Add your key"));
        assert!(of("ключ").unwrap_err().contains("characters"));
        assert!(of("a b").is_err());
    }

    #[test]
    fn plain_text_keeps_its_lines() {
        assert_eq!(plain("a*b\n\n  c\n==="), "a\\*b  \n\n\u{a0}\u{a0}c  \n\\===  ");
        assert_eq!(plain("Привет 👋"), "Привет 👋  ");
    }

    #[test]
    fn remote_images_are_text_but_code_is_untouched() {
        let shown = answer_markdown("![x](https://a.b/c)\n`![y]` ok\n```rust\nvec![1];\n```\n![z](u)");
        assert!(shown.starts_with("!\\[x]") && shown.ends_with("!\\[z](u)"), "{shown}");
        assert!(shown.contains("`![y]`") && shown.contains("vec![1];"), "{shown}");
        assert!(code_block("json", "a ```` b").starts_with("`````json\n"));
    }

    #[test]
    fn damaged_stores_do_not_break_a_command() {
        assert_eq!(entries(&mut json!({"items": "x"}), "items").unwrap().len(), 0);
        assert_eq!(entries(&mut json!({"items": [1]}), "items").unwrap().len(), 1);
        assert!(entries(&mut json!([1]), "items").is_err());
    }

    #[test]
    fn numbers_and_times() {
        assert_eq!((grouped(0), grouped(999), grouped(1_234_567)), ("0".into(), "999".into(), "1,234,567".into()));
        assert_eq!((plural(1, "turn"), plural(2, "turn")), ("1 turn".into(), "2 turns".into()));
        assert_eq!((local_time(&json!(i64::MAX)), local_time(&json!("x"))), (String::new(), String::new()));
        assert!(local_time(&json!(1_767_323_045_000_i64)).starts_with("2026-01-0"));
        assert_eq!((number(&json!("0.5")), number(&json!("NaN")), number(&json!(null))), (Some(0.5), None, None));
    }
}
