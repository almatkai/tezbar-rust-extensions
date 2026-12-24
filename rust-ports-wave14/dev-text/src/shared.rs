//! What several of these extensions need from the host and the view.
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// A regular expression that is compiled once.
macro_rules! rx {
    ($pattern:expr) => {{
        static CELL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        CELL.get_or_init(|| regex::Regex::new($pattern).expect("the pattern is constant"))
    }};
}
pub(crate) use rx;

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
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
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

/// A code block that `text` cannot close early.
pub fn fence(text: &str, language: &str) -> String {
    let (mut longest, mut run) = (0, 0);
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let marks = "`".repeat(longest.max(2) + 1);
    format!("{marks}{language}\n{}\n{marks}", text.trim_end_matches('\n'))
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

/// Label rows of a metadata panel. `kind` is `Detail` or `List.Item.Detail`.
pub fn labels(kind: &str, rows: &[(&str, String)]) -> Value {
    let row = |(title, text): &(&str, String)| {
        ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![])
    };
    ui::node(&format!("{kind}.Metadata"), json!({}), rows.iter().map(row).collect())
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
    fn a_fence_is_longer_than_any_run_inside() {
        assert_eq!(fence("a\n```\nb\n", "sh"), "````sh\na\n```\nb\n````");
        assert_eq!(fence("", ""), "```\n\n```");
    }
}