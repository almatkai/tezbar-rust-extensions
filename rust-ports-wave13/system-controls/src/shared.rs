//! What the five extensions share: host prompts, notices and blocking work.
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;

/// Runs a system call off the protocol thread.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| "The system call stopped unexpectedly".to_string())?
}

/// Asks before something that cannot be undone. Anything but a clear yes is a no.
pub async fn confirm(
    ctx: &ExtensionContext,
    title: &str,
    message: &str,
    button: &str,
) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({"type": "warning", "title": title, "message": message, "buttons": ["Cancel", button]}),
        )
        .await?;
    Ok(reply["response"] == 1)
}

pub async fn hide_window(ctx: &ExtensionContext) -> Result<(), String> {
    ctx.host("host.window.visibility", json!({"visible": false})).await?;
    Ok(())
}

/// Adds a short message to a view that is shown again after an action.
pub fn with_notice(mut view: Value, outcome: Result<String, String>) -> Value {
    let (style, text) = match outcome {
        Ok(text) => ("success", text),
        Err(text) => ("failure", text),
    };
    view["effects"] = json!([{"kind": "toast", "style": style, "title": text, "message": ""}]);
    view
}

/// A checkbox preference; the manifest default applies when it is absent.
pub fn flag(payload: &Value, name: &str, default: bool) -> bool {
    payload["preferences"][name].as_bool().unwrap_or(default)
}

/// A text argument or preference. Some callers send a number.
pub fn word(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}
