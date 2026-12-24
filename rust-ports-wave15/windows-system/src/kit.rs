//! Small pieces the ten extensions share: prompts, preferences, view helpers.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Only reachable when the manifest and the code disagree.
pub const UNKNOWN: &str = "Unknown command";

/// Runs a system call off the protocol thread.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| "The system call stopped unexpectedly".to_string())?
}

/// Asks before something that cannot be taken back. Anything but a clear yes is a no.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({"type": "warning", "title": title, "message": message, "buttons": ["Cancel", button]});
    Ok(ctx.host("host.dialog.confirm", question).await?["response"] == 1)
}

pub async fn hide_window(ctx: &ExtensionContext) -> Result<(), String> {
    ctx.host("host.window.visibility", json!({"visible": false})).await?;
    Ok(())
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

/// Adds a short message to a view that is shown again after an action.
pub fn with_notice(mut view: Value, outcome: Result<String, String>) -> Value {
    let (text, good) = match outcome {
        Ok(text) => (text, true),
        Err(text) => (text, false),
    };
    view["effects"] = ui::toast(&text, "", good)["effects"].take();
    view
}

/// A checkbox preference; the manifest default applies when it is absent.
pub fn flag(payload: &Value, name: &str, default: bool) -> bool {
    payload["preferences"][name].as_bool().unwrap_or(default)
}

/// A text argument, preference or form field. Some callers send a number.
pub fn word(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

pub fn preference(payload: &Value, name: &str) -> String {
    word(&payload["preferences"][name])
}

/// A number typed by a person: the default when it is not one, otherwise kept within limits.
pub fn number(value: &Value, default: f64, least: f64, most: f64) -> f64 {
    match word(value).parse::<f64>() {
        Ok(number) if number.is_finite() => number.clamp(least, most),
        _ => default,
    }
}

#[cfg(any(windows, feature = "fixture-network"))]
pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Gives the action `id` a keyboard shortcut. `ctrl` stands for Command on a Mac.
pub fn shortcut(view: &mut View, id: &str, modifiers: &[&str], key: &str) {
    if let Some(action) = view.actions.iter_mut().find(|a| a["id"] == id) {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

pub fn destructive(view: &mut View, id: &str) {
    if let Some(action) = view.actions.iter_mut().find(|a| a["id"] == id) {
        action["style"] = json!("destructive");
    }
}

/// The main shortcut key of this computer.
pub const MAIN_KEY: &str = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };

/// The side panel of a row, or the whole of a Detail when `kind` is "Detail".
pub fn panel(kind: &str, markdown: Option<&str>, rows: &[(String, String)]) -> Value {
    let mut props = json!({});
    if let Some(markdown) = markdown {
        props["markdown"] = json!(markdown);
    }
    let mut detail = ui::node(kind, props, vec![]);
    if !rows.is_empty() {
        let label = format!("{kind}.Metadata.Label");
        let children = rows
            .iter()
            .map(|(title, text)| ui::node(&label, json!({"title": title, "text": text}), vec![]))
            .collect();
        detail["metadata"] = ui::node(&format!("{kind}.Metadata"), json!({}), children);
    }
    detail
}

pub fn rows(pairs: &[(&str, String)]) -> Vec<(String, String)> {
    pairs.iter().map(|(title, text)| ((*title).to_owned(), text.clone())).collect()
}

#[cfg(windows)]
pub fn data_uri(kind: &str, bytes: &[u8]) -> String {
    use base64::Engine;
    format!("data:{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// "1 minute 5 seconds", for messages.
#[cfg(any(windows, test))]
pub fn duration_words(seconds: u64) -> String {
    let part = |amount: u64, unit: &str| match amount {
        0 => None,
        1 => Some(format!("1 {unit}")),
        many => Some(format!("{many} {unit}s")),
    };
    let parts: Vec<String> =
        [part(seconds / 3600, "hour"), part(seconds / 60 % 60, "minute"), part(seconds % 60, "second")]
            .into_iter()
            .flatten()
            .collect();
    if parts.is_empty() {
        return "0 seconds".into();
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_fall_back_and_stay_in_range() {
        assert_eq!(number(&json!(" 12 "), 60.0, 10.0, 600.0), 12.0);
        assert_eq!(number(&json!(5000), 60.0, 10.0, 600.0), 600.0);
        for bad in [json!("NaN"), json!("soon"), json!(""), json!(null), json!("🙂"), json!("inf")] {
            assert_eq!(number(&bad, 60.0, 10.0, 600.0), 60.0);
        }
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration_words(0), "0 seconds");
        assert_eq!(duration_words(61), "1 minute 1 second");
        assert_eq!(duration_words(7200), "2 hours");
    }

    #[test]
    fn panels_carry_their_rows() {
        let detail = panel("List.Item.Detail", None, &rows(&[("Имя", "🙂".into())]));
        assert_eq!(detail["metadata"]["children"][0]["type"], "List.Item.Detail.Metadata.Label");
        assert_eq!(detail["metadata"]["children"][0]["props"]["text"], "🙂");
    }
}
