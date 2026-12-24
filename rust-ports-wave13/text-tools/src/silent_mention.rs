//! Silent Mention: an invisible character after `@`, `#` and `.` keeps an app from turning
//! a handle, hashtag or address into a link or a notification.
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Word joiner: takes no space and does not allow a line break.
const JOINER: char = '\u{2060}';

/// `None` if the text has nothing left to silence.
fn silent(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len() + 16);
    let mut chars = text.chars().peekable();
    let mut changed = false;
    while let Some(c) = chars.next() {
        out.push(c);
        if matches!(c, '@' | '#' | '.') && chars.peek() != Some(&JOINER) {
            out.push(JOINER);
            changed = true;
        }
    }
    changed.then_some(out)
}

async fn copy(ctx: &ExtensionContext, text: &str) -> CoreResult {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view("Copied to the clipboard"))
}

const NOTHING: &str = "This text has no @, # or . to silence";

async fn replace_selection(ctx: &ExtensionContext) -> Result<(), String> {
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await;
    let selected = reply.ok().and_then(|r| r.as_str().or_else(|| r["text"].as_str()).map(str::to_owned));
    let selected = selected
        .filter(|text| !text.trim().is_empty())
        .ok_or("No text is selected. Select text in any app, or type it as the argument.")?;
    let text = silent(&selected).ok_or(NOTHING)?;
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text").map(|_| ())
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    _state: &mut Value,
) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    if command == "copy-zero-width-space" {
        return copy(ctx, &JOINER.to_string()).await;
    }
    let argument = ui::text(&payload["argumentValues"], "text");
    if !argument.trim().is_empty() {
        return copy(ctx, &silent(argument).ok_or(NOTHING)?).await;
    }
    // The selection belongs to the app behind this window, so that app needs the focus.
    ctx.host("host.window.visibility", json!({"visible": false})).await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    if let Err(error) = replace_selection(ctx).await {
        let _ = ctx.host("host.window.visibility", json!({"visible": true})).await;
        return Err(error);
    }
    Ok(sdk::no_view("Replaced the selected text"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_followed_by_one_joiner() {
        assert_eq!(silent("@я #tag a.b.").as_deref(), Some("@\u{2060}я #\u{2060}tag a.\u{2060}b.\u{2060}"));
        assert_eq!(silent("👋 https://x.com/@a").as_deref(), Some("👋 https://x.\u{2060}com/@\u{2060}a"));
        // Running it twice does not add a second one.
        assert_eq!(silent(&silent("@a.b").unwrap()), None);
        assert_eq!(silent("plain"), None);
        assert_eq!(silent(""), None);
    }
}
