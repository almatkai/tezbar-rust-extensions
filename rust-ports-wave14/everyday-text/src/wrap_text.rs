//! Wrap Text: puts brackets, quotes or any other marks around the text selected in another app.
use crate::shared;
use base64::Engine;
use serde_json::{json, Value};
use std::{io::Write, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use unicode_segmentation::UnicodeSegmentation;

const PAIRS: [(&str, &str); 8] =
    [("(", ")"), ("[", "]"), ("{", "}"), ("<", ">"), ("«", "»"), ("‹", "›"), ("“", "”"), ("‘", "’")];

/// What goes left and right of the text for a wrapper the user typed.
fn sides(raw: &str) -> Option<(String, String)> {
    let marks: Vec<&str> = raw.trim().graphemes(true).collect();
    let first = *marks.first()?;
    if marks.iter().all(|mark| *mark == first) {
        let (left, right) = PAIRS.into_iter().find(|(l, r)| first == *l || first == *r).unwrap_or((first, first));
        return Some((left.repeat(marks.len()), right.repeat(marks.len())));
    }
    if marks.len().is_multiple_of(2) {
        let (left, right) = marks.split_at(marks.len() / 2);
        return Some((left.concat(), right.concat()));
    }
    Some((marks.concat(), marks.concat()))
}

/// The clipboard as it was before the paste, which has to use the clipboard itself.
enum Before {
    Text(String),
    Picture(tempfile::NamedTempFile),
    Files,
    Nothing,
}

async fn remember(ctx: &ExtensionContext) -> Before {
    let content = ctx.host("host.clipboard.read", json!({"format": "content"})).await.unwrap_or_default();
    if content["hasFiles"] == true {
        return Before::Files;
    }
    if let Some(text) = content["text"].as_str().filter(|t| !t.is_empty()) {
        return Before::Text(text.to_owned());
    }
    let picture = ctx.host("host.clipboard.read", json!({"format": "image"})).await.unwrap_or_default();
    let bytes = picture["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok());
    let folder = ctx.paths.temp_dir.clone();
    let saved = bytes.and_then(|bytes| {
        let mut file = tempfile::Builder::new().suffix(".png").tempfile_in(folder).ok()?;
        file.write_all(&bytes).ok()?;
        Some(file)
    });
    saved.map_or(Before::Nothing, Before::Picture)
}

async fn restore(ctx: &ExtensionContext, before: Before) -> Result<(), String> {
    let error = "The clipboard could not be restored";
    match before {
        Before::Text(text) => ui::checked(sdk::copy(ctx, &text).await?, error).map(|_| ()),
        Before::Picture(file) => {
            let reply = ctx.host("host.clipboard.writeImage", json!({"path": file.path()})).await?;
            ui::checked(reply, error).map(|_| ())
        }
        Before::Files => Err("The copied files are no longer on the clipboard".into()),
        Before::Nothing => Ok(()),
    }
}

async fn wrap(ctx: &ExtensionContext, left: &str, right: &str) -> CoreResult {
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.unwrap_or_default();
    let selected = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default();
    if selected.is_empty() {
        return Err("No text is selected. Select text in any app and try again.".into());
    }
    if selected.len() > shared::TEXT_LIMIT {
        return Err("The selected text is too long. The limit is 4 MB.".into());
    }
    let before = remember(ctx).await;
    shared::paste(ctx, &format!("{left}{selected}{right}")).await?;
    // The other app reads the clipboard a moment after the key press.
    tokio::time::sleep(Duration::from_millis(300)).await;
    Ok(sdk::no_view(&match restore(ctx, before).await {
        Ok(()) => "Text wrapped".to_owned(),
        Err(reason) => format!("Text wrapped. {}.", reason.trim_end_matches('.')),
    }))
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
    let wrapper = match command {
        "wrap_brackets" => "[]",
        "wrap_single_quotes" => "''",
        "wrap_double_quotes" => "\"\"",
        "wrap_curly" => "{}",
        "wrap_parentheses" => "()",
        _ => "",
    };
    let (left, right) = match wrapper.split_at_checked(1) {
        Some((left, right)) => (left.to_owned(), right.to_owned()),
        None => sides(ui::text(&payload["argumentValues"], "wrapper")).ok_or("Enter at least one character to wrap with")?,
    };
    // The selection belongs to the app behind this window.
    shared::step_aside(ctx).await?;
    let result = wrap(ctx, &left, &right).await;
    if result.is_err() {
        shared::come_back(ctx).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrappers_become_two_sides() {
        for (raw, left, right) in [
            ("*", "*", "*"),
            (" < ", "<", ">"),
            ("}", "{", "}"),
            ("»", "«", "»"),
            ("**", "**", "**"),
            ("((", "((", "))"),
            (">>", "<<", ">>"),
            ("<>", "<", ">"),
            ("[[]]", "[[", "]]"),
            ("/**/", "/*", "*/"),
            ("abc", "abc", "abc"),
            ("я", "я", "я"),
            // One emoji can be several code points.
            ("👨‍👩‍👧", "👨‍👩‍👧", "👨‍👩‍👧"),
            ("👋🏽🎉", "👋🏽", "🎉"),
        ] {
            assert_eq!(sides(raw), Some((left.into(), right.into())), "{raw}");
        }
        assert_eq!(sides("  "), None);
    }
}
