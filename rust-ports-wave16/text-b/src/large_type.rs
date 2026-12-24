//! Large Type: shows a text so large that it can be read from the other side of a room.
mod draw;

use crate::shared::{self, setting, shortcut, switched_on};
use base64::Engine;
use draw::Style;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use unicode_segmentation::UnicodeSegmentation;

/// Characters that are drawn. More would be a long scroll.
const MOST: usize = 600;

fn form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let ids = [view.submit("Show in Large Type", "show", Value::Null)];
    let field = shared::field("Form.TextArea", "text", "Text", ui::text(state, "text"), "Text to show in large type");
    view.finish(state, "Enter Text", ui::node("Form", json!({"actionIds": ids}), vec![field]))
}

/// The text without characters that have no picture, cut to what is drawn.
fn drawable(text: &str) -> (String, bool) {
    let clean: String = text.replace("\r\n", "\n").chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
    match clean.trim().grapheme_indices(true).nth(MOST) {
        Some((end, _)) => (clean.trim()[..end].to_owned(), true),
        None => (clean.trim().to_owned(), false),
    }
}

async fn show(command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (text, cut) = drawable(ui::text(state, "text"));
    let style = Style {
        monospace: setting(payload, "fontStyle") == "monospace",
        indexed: switched_on(payload, "indexedType", false),
        colored: switched_on(payload, "colorCode", true),
    };
    let mut markdown = String::new();
    if text.is_empty() {
        markdown.push_str(match command {
            "show-selected-text" => "## No text is selected\n\nSelect text in any app and open this command again.",
            _ => "## There is no text on the clipboard\n\nCopy some text and choose Refresh.",
        });
    } else {
        let pictures = shared::compute(move || draw::pictures(&text, style)).await??;
        for picture in &pictures.pngs {
            let data = base64::engine::general_purpose::STANDARD.encode(picture);
            markdown.push_str(&format!("![Text](data:image/png;base64,{data})\n\n"));
        }
        if cut || pictures.cut {
            markdown.push_str("The text is long. Only its beginning is shown.");
        }
    }
    let mut view = ui::View::default();
    let mut ids = vec![];
    if !ui::text(state, "text").trim().is_empty() {
        ids.push(view.action("Copy Text", "copy", Value::Null));
    }
    if command == "index" {
        ids.push(view.action("Edit Text", "edit", Value::Null));
    } else {
        ids.push(view.action("Refresh", "refresh", Value::Null));
        shortcut(&mut view, &["cmd"], "r");
    }
    ids.push(view.action("Open Settings", "settings", Value::Null));
    let mut root = json!({"markdown": markdown, "actionIds": ids});
    if command == "index" {
        root["backActionId"] = json!(view.callback("edit", Value::Null));
    }
    Ok(view.finish(state, "Large Type", ui::node("Detail", root, vec![])))
}

async fn read(ctx: &ExtensionContext, command: &str) -> Result<String, String> {
    if command != "show-selected-text" {
        return shared::clipboard_text(ctx).await;
    }
    shared::step_aside(ctx).await?;
    let text = shared::selected_text(ctx).await;
    shared::come_back(ctx).await;
    text
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN if command == "index" => return Ok(form(state)),
        shared::RUN => {
            state["text"] = json!(read(ctx, command).await?);
            return show(command, payload, state).await;
        }
        shared::ACTION => {}
        _ => return Ok(sdk::unchanged()),
    }
    match ui::route(state, payload).as_ref().map(|(verb, _)| verb.as_str()) {
        Some("show") => {
            let text = ui::text(&payload["formValues"], "text");
            if drawable(text).0.is_empty() {
                return Err("Enter some text first".into());
            }
            if text.len() > shared::TEXT_LIMIT {
                return Err("The text is too long. The limit is 4 MB.".into());
            }
            state["text"] = json!(text);
            show(command, payload, state).await
        }
        Some("refresh") => {
            state["text"] = json!(read(ctx, command).await?);
            show(command, payload, state).await
        }
        Some("copy") => ui::copy_text(ctx, ui::text(state, "text"), "Copied the text").await,
        Some("settings") => shared::open_settings(ctx).await,
        _ if command == "index" => Ok(form(state)),
        _ => show(command, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_drawable_text_is_kept() {
        assert_eq!(drawable(" a\u{1}\r\nб\t👋 "), ("a\nб\t👋".into(), false));
        let (text, cut) = drawable(&"👨‍👩‍👧".repeat(MOST + 1));
        assert_eq!((text.graphemes(true).count(), cut), (MOST, true));
        assert_eq!(drawable("\n \u{7}").0, "");
    }
}
