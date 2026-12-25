//! Small helpers shared by the extensions of this lane.
use serde_json::{json, Value};
use std::hash::{Hash, Hasher};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Reply,
};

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
    fn send(&mut self, title: &str, verb: &str) -> String {
        self.button("submit-form", title, verb, Value::Null)
    }

    fn send_with(&mut self, title: &str, verb: &str, data: &str) -> String {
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

/// A list that could not be loaded.
pub fn trouble(state: &mut Value, title: &str, headline: &str, reason: &str) -> Value {
    let mut view = View::default();
    let actions = vec![view.act("Refresh", "refresh", Value::Null), view.act("Open Settings", "settings", Value::Null)];
    let root = ui::node("List", json!({"actionIds": actions}), vec![ui::empty("List.EmptyView", headline, reason, &actions)]);
    show(view, state, title, root)
}

pub async fn settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open its settings")?;
    Ok(sdk::unchanged())
}

/// The selected text, exactly as it is.
pub async fn selection(ctx: &ExtensionContext, limit: usize) -> Result<String, String> {
    const NOTHING: &str = "No text is selected. Select some text in another app and try again.";
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.map_err(|_| NOTHING)?;
    given(&reply, NOTHING, limit)
}

/// The text on the clipboard, exactly as it is.
pub async fn clipboard(ctx: &ExtensionContext, limit: usize) -> Result<String, String> {
    const NOTHING: &str = "There is no text on the clipboard.";
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.map_err(|_| "Tezbar could not read the clipboard")?;
    given(&reply, NOTHING, limit)
}

fn given(reply: &Value, nothing: &str, limit: usize) -> Result<String, String> {
    let text = said_by_host(reply);
    if text.trim().is_empty() {
        return Err(nothing.into());
    }
    if text.len() > limit {
        return Err("This text is too long. Use a shorter part of it.".into());
    }
    Ok(text)
}

/// The text of a host reply, which is a string or an object with `text`.
pub fn said_by_host(reply: &Value) -> String {
    reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned()
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text").map(|_| ())
}

/// The JSON of a reply. The service's own words are kept when they say more than the status does,
/// but never with a secret in them.
pub fn read(reply: Reply, secret: &str) -> CoreResult {
    if matches!(reply.status, 400 | 402 | 403 | 405..=428) {
        let said = said(&reply.json().unwrap_or_default(), secret);
        if !said.is_empty() {
            return Err(format!("The service refused the request (HTTP {}): {said}", reply.status));
        }
    }
    reply.success()?.json()
}

/// The error message in a response body, in any of the usual places.
pub fn said(body: &Value, secret: &str) -> String {
    let places = [
        &body["error"]["message"],
        &body["error"][0]["msg"],
        &body["detail"][0]["msg"],
        &body["detail"],
        &body["message"],
        &body["error"],
    ];
    let text = places.iter().find_map(|v| v.as_str()).unwrap_or_default();
    let text = ui::clean_line(text, 300);
    if secret.is_empty() { text } else { text.replace(secret, "[hidden]") }
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, body: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": title, "message": title, "detail": body,
        "buttons": ["Cancel", button], "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply == true || reply["response"] == 1 || reply["confirmed"] == true)
}

/// Adds a status line to a view.
pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    let style = if success { "success" } else { "failure" };
    reply["effects"] = json!([{"kind": "toast", "style": style, "title": text, "message": ""}]);
    reply
}

/// The screen for a command that works with the selected text when there is none.
pub fn no_text(state: &mut Value, reason: &str) -> Value {
    let mut view = View::default();
    let actions = vec![view.act("Try Again", "start", Value::Null), view.act("Use Clipboard Text", "clipboard", Value::Null)];
    let body = format!("{reason} You can also copy the text and use it from the clipboard.");
    message(view, state, "There is no text to work with", &body, actions)
}

/// Local time from milliseconds since 1970.
pub fn local_time(value: &Value) -> Option<String> {
    let time = chrono::DateTime::from_timestamp_millis(value.as_i64().filter(|n| *n > 0)?)?;
    Some(time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
}

pub fn plural(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

/// `count` for the state of a session.
pub fn size(value: &Value, default: usize) -> usize {
    value.as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(default)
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
            view.hook("back", Value::Null);
            view.act("Back", "back", Value::Null);
            assert_eq!(view.actions.len(), 3);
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
        let text = read(reply(400, r#"{"error":{"message":"Bad key sk-1 here"}}"#), "sk-1").unwrap_err();
        assert!(text.contains("Bad key [hidden] here"), "{text}");
        for body in [r#"{"message":"No"}"#, r#"{"detail":"No"}"#, r#"{"detail":[{"msg":"No"}]}"#, r#"{"error":[{"code":2,"msg":"No"}]}"#] {
            assert!(read(reply(422, body), "").unwrap_err().ends_with(": No"), "{body}");
        }
        assert!(read(reply(401, r#"{"message":"No"}"#), "").unwrap_err().contains("credentials"));
        assert!(read(reply(400, "<html>"), "").unwrap_err().contains("400"));
        assert!(read(reply(200, "<html>"), "").unwrap_err().contains("JSON"));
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
        assert_eq!(plain(""), "");
        assert_eq!(plain("Привет 👋"), "Привет 👋  ");
    }

    #[test]
    fn remote_images_are_text_but_code_is_untouched() {
        let shown = answer_markdown("![x](https://a.b/c)\n`![y]` ok\n```rust\nvec![1];\n```\n![z](u)");
        assert!(shown.starts_with("!\\[x]") && shown.ends_with("!\\[z](u)"), "{shown}");
        assert!(shown.contains("`![y]`") && shown.contains("vec![1];"), "{shown}");
    }
}
