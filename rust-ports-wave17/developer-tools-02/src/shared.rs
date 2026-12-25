//! Host calls, form fields and small text helpers that several extensions here need.
use serde_json::{json, Value};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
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

pub const RUN: &str = "extension:run-command";
pub const ACTION: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const REFRESH: &str = "extension:refresh-session";

/// The longest text any command here works on.
pub const TEXT_LIMIT: usize = 4 * 1024 * 1024;

pub fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// The first `max` characters, with an ellipsis if something was cut.
pub fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// One short line that stands for a whole text.
pub fn glimpse(text: &str, max: usize) -> String {
    shorten(&ui::clean_line(&shorten(text, max * 8), usize::MAX), max)
}

pub fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// At most `bytes` bytes of `text`, cut between characters.
pub fn head(text: &str, bytes: usize) -> &str {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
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

// ---------------------------------------------------------------- Settings

pub fn setting<'a>(payload: &'a Value, name: &str) -> &'a str {
    ui::text(&payload["preferences"], name)
}

/// A checkbox. `default` is for a setting the app did not send.
pub fn switched_on(payload: &Value, name: &str, default: bool) -> bool {
    payload["preferences"][name].as_bool().unwrap_or(default)
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

// ---------------------------------------------------------------- Clipboard, selection, window

fn within_limit(reply: &Value) -> Result<String, String> {
    let text = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default();
    if text.len() > TEXT_LIMIT {
        return Err("The text is too long. The limit is 4 MB.".into());
    }
    Ok(text.to_owned())
}

pub async fn clipboard_text(ctx: &ExtensionContext) -> Result<String, String> {
    within_limit(&ctx.host("host.clipboard.read", json!({"format": "text"})).await?)
}

/// The text selected in the app that has the focus; empty when there is none. Tezbar has to be
/// hidden first, see `step_aside`.
pub async fn selected_text(ctx: &ExtensionContext) -> Result<String, String> {
    match ctx.host("host.selection.read", json!({"kind": "text"})).await {
        Ok(reply) => within_limit(&reply),
        Err(_) => Ok(String::new()),
    }
}

/// The selection or the clipboard, whichever has text, in the wanted order.
pub async fn selection_or_clipboard(ctx: &ExtensionContext, selection_first: bool) -> Result<String, String> {
    if !selection_first {
        let copied = clipboard_text(ctx).await?;
        if !copied.is_empty() {
            return Ok(copied);
        }
    }
    let selected = selected_text(ctx).await?;
    if !selected.is_empty() || !selection_first {
        return Ok(selected);
    }
    clipboard_text(ctx).await
}

pub async fn copy(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(|_| ())
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text").map(|_| ())
}

/// Hides Tezbar, so that the app behind it has the focus.
pub async fn step_aside(ctx: &ExtensionContext) -> Result<(), String> {
    ctx.host("host.window.visibility", json!({"visible": false})).await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    Ok(())
}

pub async fn come_back(ctx: &ExtensionContext) {
    let _ = ctx.host("host.window.visibility", json!({"visible": true})).await;
}

/// Shows Tezbar again if something went wrong, so that the reason is seen.
pub async fn back_on_error<T>(ctx: &ExtensionContext, result: Result<T, String>) -> Result<T, String> {
    if result.is_err() {
        come_back(ctx).await;
    }
    result
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let ask = json!({"title": title, "message": message, "buttons": ["Cancel", button], "type": "warning"});
    Ok(ctx.host("host.dialog.confirm", ask).await?["response"] == 1)
}

/// The stack of a thread for `compute`.
pub const STACK: usize = 16 * 1024 * 1024;

/// Runs slow or deeply recursive work on a thread of its own with a large stack.
pub async fn compute<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let failed = || "The work could not be finished".to_owned();
    let (done, result) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            let _ = done.send(work());
        })
        .map_err(|_| failed())?;
    result.await.map_err(|_| failed())
}

// ---------------------------------------------------------------- Views

/// Finishes a view that changes only when the person does something.
pub fn finish(view: View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn icon(source: &str, tint: &str) -> Value {
    if tint.is_empty() { json!(source) } else { json!({"source": source, "tintColor": tint}) }
}

/// A row of a metadata panel. `kind` is `Detail` or `List.Item.Detail`.
pub fn label(kind: &str, title: &str, text: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![])
}

/// Adds a notice to a view.
pub fn with_notice(mut reply: Value, title: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(title, "", success)["effects"].take();
    reply
}

/// A form field that starts with `value` and afterwards belongs to the person typing.
pub fn field(kind: &str, id: &str, title: &str, value: &str, placeholder: &str) -> Value {
    ui::node(kind, json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder}), vec![])
}

pub fn checkbox(id: &str, title: &str, label: &str, on: bool) -> Value {
    ui::node("Form.Checkbox", json!({"id": id, "title": title, "label": label, "defaultValue": on}), vec![])
}

pub fn choices<'a>(id: &str, title: &str, chosen: &str, options: impl Iterator<Item = (&'a str, &'a str)>) -> Value {
    let options = options
        .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": chosen}), options)
}

/// Replaces what is typed in a text field. The app does it only while the field still holds
/// `shown`, so that newer typing wins.
pub fn replace_text(field: &mut Value, shown: &str, value: &str) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let token = format!("r-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let props = &mut field["props"];
    (props["value"], props["replacementBase"], props["replacementId"]) = (json!(value), json!(shown), json!(token));
}

pub fn description(title: &str, text: &str) -> Value {
    let mut props = json!({"text": text});
    if !title.is_empty() {
        props["title"] = json!(title);
    }
    ui::node("Form.Description", props, vec![])
}

/// A callback whose id never changes. A text field sends one for every key press, and a new id
/// per drawing would lose the presses that cross with it.
pub fn fixed(view: &mut View, verb: &str) -> String {
    view.routes.insert(verb.to_owned(), json!({"verb": verb, "data": null}));
    verb.to_owned()
}

/// Gives the action made last a keyboard shortcut; `cmd` means Ctrl outside macOS.
pub fn shortcut(view: &mut View, modifiers: &[&str], key: &str) {
    let modifiers: Vec<_> =
        modifiers.iter().map(|m| if *m == "cmd" && !cfg!(target_os = "macos") { "ctrl" } else { *m }).collect();
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_cut_between_characters() {
        assert_eq!(shorten("Привет 👋", 7), "Привет …");
        assert_eq!(shorten("👋👋", 2), "👋👋");
        assert_eq!(glimpse("  раз\n\tдва  три ", 7), "раз два…");
        assert_eq!(glimpse("", 5), "");
    }
}
