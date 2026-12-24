//! Host calls, form fields and number formatting that several extensions here need.
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

pub const TEXT_LIMIT: usize = 4 * 1024 * 1024;

/// JavaScript's idea of white space: Unicode's, plus the byte order mark.
pub fn blank(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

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

/// The shortest text that reads back as the same number, with an exponent only for
/// very large and very small ones.
pub fn number_text(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if (1e-6..1e21).contains(&value.abs()) {
        return value.to_string();
    }
    let text = format!("{value:e}");
    match text.split_once('e') {
        Some((digits, power)) if !power.starts_with('-') => format!("{digits}e+{power}"),
        _ => text,
    }
}

pub async fn clipboard_text(ctx: &ExtensionContext) -> Result<String, String> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
    Ok(reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned())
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

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let ask = json!({"title": title, "message": message, "buttons": ["Cancel", button], "type": "warning"});
    Ok(ctx.host("host.dialog.confirm", ask).await?["response"] == 1)
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

pub async fn open_path(ctx: &ExtensionContext, path: &str) -> CoreResult {
    ui::checked(sdk::open(ctx, path).await?, "Tezbar could not open that file")?;
    Ok(sdk::unchanged())
}

pub async fn reveal(ctx: &ExtensionContext, path: &str) -> CoreResult {
    let reply = ctx.host("host.shell.reveal", json!({"path": path})).await?;
    ui::checked(reply, "Tezbar could not show that file")?;
    Ok(sdk::unchanged())
}

/// Where the SDK keeps a store, for actions that open the file itself.
pub fn store_path(ctx: &ExtensionContext, name: &str) -> PathBuf {
    ctx.paths.data_dir.join(name).join("storage.json")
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

pub fn options<'a>(kind: &str, choices: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<Value> {
    choices.map(|(value, title)| ui::node(kind, json!({"value": value, "title": title}), vec![])).collect()
}

/// Gives the action made last a keyboard shortcut; `cmd` means Ctrl outside macOS.
pub fn shortcut(view: &mut View, modifiers: &[&str], key: &str) {
    let modifiers: Vec<_> = modifiers
        .iter()
        .map(|m| if *m == "cmd" && !cfg!(target_os = "macos") { "ctrl" } else { *m })
        .collect();
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

pub fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_like_a_calculator() {
        for (value, expected) in [
            (0.0, "0"),
            (-0.0, "0"),
            (540.0, "540"),
            (-2.5, "-2.5"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e20, "100000000000000000000"),
            (1e21, "1e+21"),
            (-1.5e300, "-1.5e+300"),
            (0.000001, "0.000001"),
            (1.5e-7, "1.5e-7"),
        ] {
            assert_eq!(number_text(value), expected);
        }
    }

    #[test]
    fn long_text_is_cut_between_characters() {
        assert_eq!(shorten("Привет 👋", 7), "Привет …");
        assert_eq!(shorten("👋👋", 2), "👋👋");
        assert_eq!(shorten("", 0), "");
    }
}
