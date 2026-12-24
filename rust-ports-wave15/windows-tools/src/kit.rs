//! Small helpers shared by the extensions of this lane.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Rows drawn at once; scrolling to the end asks for more.
pub const PAGE: usize = 100;

pub async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    ui::checked(ctx.host(method, params).await?, "Tezbar could not do that")
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    effect(ctx, "host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

#[cfg(windows)]
pub async fn confirm(ctx: &ExtensionContext, title: &str, detail: &str, button: &str) -> Result<bool, String> {
    let ask = json!({"title": title, "message": title, "detail": detail, "buttons": ["Cancel", button], "type": "warning"});
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply == true || reply["response"] == 1)
}

/// Starts a program after Tezbar's window went out of its way. When the start fails, the window
/// comes back, because the reason is shown there.
pub async fn start_hidden<F>(ctx: &ExtensionContext, start: F, done: &str) -> CoreResult
where
    F: std::future::Future<Output = Result<(), String>>,
{
    let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
    if let Err(reason) = start.await {
        let _ = ctx.host("host.window.visibility", json!({"visible": true})).await;
        return Err(reason);
    }
    Ok(ui::hud(done))
}

/// The view with a short notice on top of it.
#[cfg(windows)]
pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(text, "", success)["effects"].take();
    reply
}

/// A list that does its own searching.
pub fn list(placeholder: &str, rows: Vec<Value>, more: bool) -> Value {
    ui::node(
        "List",
        json!({
            "searchBarPlaceholder": placeholder,
            "__hasServerSearch": true,
            "filtering": false,
            "pagination": {"hasMore": more, "pageSize": PAGE},
        }),
        rows,
    )
}

pub fn nothing(title: &str, detail: &str, actions: &[String]) -> Value {
    ui::empty("List.EmptyView", title, detail, actions)
}

pub fn row(id: &str, title: &str, subtitle: &str, icon: &str, notes: &[&str], actions: Vec<String>) -> Value {
    let mut item = ui::list_item(id, title, subtitle, None, actions);
    item["props"]["icon"] = json!(icon);
    item["props"]["accessories"] = notes.iter().filter(|n| !n.is_empty()).map(|n| json!({"text": n})).collect();
    item
}

/// Every typed word occurs somewhere in the text.
pub fn matches(query: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

pub fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// How many rows the open list shows.
pub fn shown(state: &Value) -> usize {
    state["shown"].as_u64().map_or(PAGE, |n| n as usize)
}

/// Handles typing and scrolling. `true` means that the list has to be drawn again.
pub fn moved(op: &str, payload: &Value, state: &mut Value) -> bool {
    match op {
        "extension:search-text-changed" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500));
            state["shown"] = json!(PAGE);
            true
        }
        "extension:load-more" => {
            state["shown"] = json!(shown(state) + PAGE);
            true
        }
        _ => false,
    }
}

/// "Program was not found" with the way to the settings.
pub fn missing(state: &mut Value, title: &str, headline: &str, detail: &str, more: &[(&str, &str)]) -> Value {
    let mut view = View::default();
    let usual = [("Open Settings", "settings"), ("Try Again", "reload")];
    let actions: Vec<String> = usual.iter().chain(more).map(|(title, verb)| view.action(title, verb, Value::Null)).collect();
    let root = ui::node("List", json!({}), vec![nothing(headline, detail, &actions)]);
    state["rows"] = Value::Null;
    view.finish(state, title, root)
}

/// A file or folder from the settings, as text.
pub fn path_setting(payload: &Value, name: &str) -> String {
    let value = &payload["preferences"][name];
    let value = value.as_array().and_then(|list| list.first()).unwrap_or(value);
    let text = value.as_str().unwrap_or_else(|| ui::text(value, "path"));
    text.trim().trim_matches('"').trim().to_owned()
}

/// A checkbox from the settings.
pub fn switch(payload: &Value, name: &str, usual: bool) -> bool {
    payload["preferences"][name].as_bool().unwrap_or(usual)
}

pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The work stopped unexpectedly".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_ignores_case_and_order() {
        assert!(matches("КОД my", "My код"));
        assert!(matches(" ", ""));
        assert!(!matches("🚀", "My код"));
    }

    #[test]
    fn a_path_setting_has_several_shapes() {
        let read = |value: Value| path_setting(&json!({"preferences": {"p": value}}), "p");
        assert_eq!(read(json!(" \"C:\\a b\" ")), "C:\\a b");
        assert_eq!(read(json!(["/x", "/y"])), "/x");
        assert_eq!(read(json!({"name": "X", "path": "/x"})), "/x");
        assert_eq!((read(Value::Null), read(json!([]))), (String::new(), String::new()));
    }

    #[test]
    fn typing_starts_at_the_first_page_again() {
        let mut state = json!({});
        assert!(moved("extension:load-more", &json!({}), &mut state) && shown(&state) == 2 * PAGE);
        assert!(moved("extension:search-text-changed", &json!({"searchText": "ж"}), &mut state));
        assert_eq!((shown(&state), &state["query"]), (PAGE, &json!("ж")));
        assert!(!moved("extension:refresh-session", &json!({}), &mut state));
    }
}
