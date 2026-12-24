//! What several of these extensions need from the host and the view.
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// The longest text that a form field gets back; a whole view may hold 2 MB.
pub const FIELD: usize = 300_000;

fn plain(reply: Value) -> String {
    let text = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default();
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    ctx.host("host.clipboard.read", json!({"format": "text"}))
        .await
        .map(plain)
        .map_err(|_| "Tezbar could not read the clipboard".into())
}

/// The text selected in the app behind this window. No selection is an empty text.
pub async fn selection(ctx: &ExtensionContext) -> String {
    if ctx.host("host.window.visibility", json!({"visible": false})).await.is_ok() {
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    ctx.host("host.selection.read", json!({"kind": "text"})).await.map(plain).unwrap_or_default()
}

pub async fn show_window(ctx: &ExtensionContext) {
    let _ = ctx.host("host.window.visibility", json!({"visible": true})).await;
}

pub async fn copy(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(|_| ())
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text")?;
    Ok(ui::hud("Pasted"))
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open its settings")?;
    Ok(sdk::unchanged())
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, body: &str, button: &str) -> Result<bool, String> {
    let ask = json!({"title": title, "message": title, "detail": body, "buttons": ["Cancel", button], "type": "warning"});
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply == true || reply["response"] == 1 || reply["confirmed"] == true)
}

/// Finishes a view that changes only when the user does something.
pub fn finish(view: View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(text, "", success)["effects"].take();
    reply
}

/// An action whose id never changes. Fast typing sends the next change before the view with new
/// ids arrives, so a field must not get a new id each time. The verb is the id itself.
pub fn fixed(view: &mut View, id: &str, title: &str) -> String {
    view.routes.insert(id.into(), json!({"verb": id, "data": null}));
    if !title.is_empty() {
        view.actions.push(json!({"kind": "submit-form", "id": id, "title": title}));
    }
    id.into()
}

/// Takes the values of a submitted form into `state["values"]`.
pub fn keep_values(state: &mut Value, sent: &Value, ids: &[&str]) {
    for id in ids.iter().filter(|id| !sent[**id].is_null()) {
        state["values"][*id] = sent[*id].clone();
    }
}

/// The app keeps typed text when a field gets the same value as before. These two properties
/// make it take `value` instead of `typed`.
pub fn replace_typed(field: &mut Value, typed: &str) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    field["props"]["replacementId"] = json!(format!("r-{next}"));
    field["props"]["replacementBase"] = json!(typed);
}

/// A code block that `text` cannot close early.
pub fn fence(text: &str, language: &str) -> String {
    let marks = "`".repeat(ticks(text).max(2) + 1);
    format!("{marks}{language}\n{}\n{marks}", text.trim_end_matches('\n'))
}

/// `text` as inline code.
pub fn code(text: &str) -> String {
    let line = text.replace(['\n', '\r'], "↵");
    let marks = "`".repeat(ticks(&line) + 1);
    let gap = if line.starts_with('`') || line.ends_with('`') || line.trim().is_empty() { " " } else { "" };
    format!("{marks}{gap}{line}{gap}{marks}")
}

/// The longest run of backticks.
fn ticks(text: &str) -> usize {
    let (mut longest, mut run) = (0, 0);
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest
}

/// At most `bytes` bytes of `text`, cut between characters.
pub fn head(text: &str, bytes: usize) -> &str {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `text`, or its start and an ellipsis.
pub fn short(text: &str, bytes: usize) -> String {
    let start = head(text, bytes);
    if start.len() < text.len() { format!("{start}…") } else { text.to_owned() }
}

pub fn options(kind: &str, rows: &[(&str, &str)]) -> Vec<Value> {
    rows.iter().map(|(value, title)| ui::node(kind, json!({"value": value, "title": title}), vec![])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cut_between_characters() {
        assert_eq!((head("привет", 3), head("👋", 3), head("ab", 9)), ("п", "", "ab"));
        assert_eq!((short("abc", 2), short("ab", 2)), ("ab…".into(), "ab".into()));
    }

    #[test]
    fn code_cannot_be_closed_early() {
        assert_eq!(fence("a\n```\nb\n", "sh"), "````sh\na\n```\nb\n````");
        assert_eq!(fence("", ""), "```\n\n```");
        assert_eq!((code("a`b"), code("`"), code("a\nb")), ("``a`b``".into(), "`` ` ``".into(), "`a↵b`".into()));
    }
}
