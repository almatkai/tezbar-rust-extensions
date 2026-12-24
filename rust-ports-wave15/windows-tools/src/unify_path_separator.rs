//! Unify Path Separator: turns all slashes in the clipboard's text one way.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "Unify Path Separators";

fn convert(text: &str, to: &str) -> String {
    let from = if to == "\\" { "/" } else { "\\" };
    text.replace(from, to)
}

fn draw(state: &mut Value) -> Value {
    let mut view = View::default();
    let rows = [("Convert to Backslash", "a/b becomes a\\b", "\\"), ("Convert to Slash", "a\\b becomes a/b", "/")];
    let rows = rows
        .iter()
        .enumerate()
        .map(|(index, (title, detail, to))| {
            let actions = vec![view.action("Convert Clipboard", "convert", *to)];
            let mut row = ui::list_item(&format!("way-{index}"), title, detail, None, actions);
            row["props"]["icon"] = json!("Switch");
            row
        })
        .collect();
    view.finish(state, TITLE, ui::node("List", json!({"searchBarPlaceholder": "Choose a direction"}), rows))
}

async fn change(ctx: &ExtensionContext, to: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
    // The app answers with the text itself, or with an object around it.
    let text = reply.as_str().unwrap_or_else(|| ui::text(&reply, "text"));
    if text.is_empty() {
        return Err("The clipboard holds no text".into());
    }
    let changed = convert(text, to);
    if changed == text {
        return Ok(ui::hud("Nothing to change in the clipboard"));
    }
    ui::copy_text(ctx, &changed, &format!("Converted: {}", ui::clean_line(&changed, 120))).await
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => Ok(draw(state)),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((_, to)) => change(ctx, to.as_str().unwrap_or("/")).await,
            None => Ok(draw(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_separators_change() {
        assert_eq!(convert("C:/Проект 🚀/a\\b\r\n  x/ ", "\\"), "C:\\Проект 🚀\\a\\b\r\n  x\\ ");
        assert_eq!(convert("C:\\a\\\\b/c", "/"), "C:/a//b/c");
        assert_eq!(convert("", "/"), "");
    }
}
