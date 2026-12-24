//! Small helpers shared by the extensions of this lane.
use crate::places;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Rows shown at once. A longer list is narrowed by typing.
pub const PAGE: usize = 100;

pub async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    ui::checked(ctx.host(method, params).await?, "Tezbar could not do that")
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    effect(ctx, "host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

/// Hides the launcher after something else came to the front. Not worth an error.
pub async fn hide(ctx: &ExtensionContext) {
    let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
}

pub async fn reveal(ctx: &ExtensionContext, path: &str) -> CoreResult {
    effect(ctx, "host.shell.reveal", json!({"path": path})).await?;
    Ok(sdk::unchanged())
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, detail: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": title, "message": title, "detail": detail,
        "buttons": ["Cancel", button], "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply == true || reply["response"] == 1)
}

/// The view with a short notice on top of it.
pub fn with_notice(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(title, message, success)["effects"].take();
    reply
}

/// A code block that text containing back-ticks cannot leave.
pub fn fence(language: &str, text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let ticks = "`".repeat(longest.max(2) + 1);
    format!("{ticks}{language}\n{}\n{ticks}", text.trim_end())
}

/// A list that does its own searching, so text typed in an earlier screen cannot hide its rows.
pub fn list(placeholder: &str, rows: Vec<Value>, action_ids: &[String]) -> Value {
    ui::node(
        "List",
        json!({
            "searchBarPlaceholder": placeholder,
            "__hasServerSearch": true,
            "filtering": false,
            "actionIds": action_ids,
        }),
        rows,
    )
}

pub fn settled(mut reply: Value) -> Value {
    reply["refreshMs"] = Value::Null;
    reply
}

/// "Open With": every installed application, to open `path` in.
pub async fn app_picker(ctx: &ExtensionContext, view: &mut View, path: &str, query: &str) -> Value {
    let back = view.callback("back", Value::Null);
    let mut root = match effect(ctx, "host.apps.list", json!({})).await {
        Ok(apps) => {
            let mut names = std::collections::HashSet::new();
            let rows: Vec<Value> = apps
                .as_array()
                .into_iter()
                .flatten()
                .filter(|app| !ui::text(app, "path").is_empty() && crate::search::contains(query, ui::text(app, "name")))
                .filter(|app| names.insert(ui::text(app, "path").to_owned()))
                .take(PAGE)
                .map(|app| {
                    let open = json!({"path": path, "app": ui::text(app, "path")});
                    let action = view.action("Open", "with-app", open);
                    ui::list_item(ui::text(app, "path"), ui::text(app, "name"), "", None, vec![action])
                })
                .collect();
            let rows = if rows.is_empty() {
                vec![ui::empty("List.EmptyView", "No applications found", "Try another name.", &[])]
            } else {
                vec![ui::section(&format!("Open {} with", places::display(path)), rows)]
            };
            list("Search applications…", rows, &[])
        }
        Err(reason) => list("", vec![ui::empty("List.EmptyView", "Could not list applications", &reason, &[])], &[]),
    };
    root["props"]["backActionId"] = json!(back);
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_blocks_hold_text_with_back_ticks() {
        assert_eq!(fence("sh", "a\n"), "```sh\na\n```");
        assert_eq!(fence("", "x ```` y"), "`````\nx ```` y\n`````");
    }
}