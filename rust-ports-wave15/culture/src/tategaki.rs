//! Lays Japanese text out in vertical columns that are read from right to left.
use crate::shared::{common, paste, with_panel, ACT, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use unicode_segmentation::UnicodeSegmentation;

const LONGEST: usize = 100_000;
/// One long line and thousands of short ones would need a huge, mostly empty table.
const MOST_CELLS: usize = 2_000_000;
/// How much of each text the side panel shows.
const PREVIEW: usize = 20_000;
const MODES: [(&str, &str, &str); 3] =
    [("none", "No Separator", ""), ("space", "Space Separator", " "), ("tab", "Tab Separator", "\t")];

/// Without empty lines at the start and the end.
fn trimmed(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    let filled = |line: &&str| !line.trim().is_empty();
    let range = lines.iter().position(filled).zip(lines.iter().rposition(filled));
    range.map(|(first, last)| lines[first..=last].join("\n")).unwrap_or_default()
}

/// Every line becomes a column; the first one is on the right. A narrow sign gets a space after
/// it, so that the columns stay straight in a font with full-width characters.
fn vertical(text: &str, separator: &str) -> Result<String, String> {
    let columns: Vec<Vec<&str>> = text.split('\n').map(|line| line.graphemes(true).collect()).collect();
    let height = columns.iter().map(Vec::len).max().unwrap_or_default();
    if height * columns.len() > MOST_CELLS {
        return Err("This text has very long and very many lines. Break up the long lines, or select less.".into());
    }
    let mut rows = Vec::with_capacity(height);
    for row in 0..height {
        let cells = columns.iter().rev().map(|column| match column.get(row) {
            Some(cell) if cell.starts_with(|c| matches!(c, ' '..='~')) => format!("{cell} "),
            Some(cell) => (*cell).to_owned(),
            None => "  ".to_owned(),
        });
        rows.push(cells.collect::<Vec<_>>().join(separator));
    }
    Ok(rows.join("\n"))
}

/// The selected text, or else the clipboard: the text and where it came from.
async fn input(ctx: &ExtensionContext) -> Result<(String, &'static str), String> {
    for (method, request, source) in [
        ("host.selection.read", json!({"kind": "text"}), "the selection"),
        ("host.clipboard.read", json!({"format": "text"}), "the clipboard"),
    ] {
        // No selection is an error in some apps. The clipboard is the way out.
        let reply = ctx.host(method, request).await.unwrap_or_default();
        let text = reply.as_str().or(reply["text"].as_str()).unwrap_or_default();
        if text.trim().is_empty() {
            continue;
        }
        if text.chars().count() > LONGEST {
            return Err("The text is too long. The limit is 100,000 characters.".into());
        }
        return Ok((trimmed(text), source));
    }
    Err("Select text in an app or copy it, then open this command again.".into())
}

/// A code block that the text itself cannot end.
fn block(text: &str) -> String {
    let mut shown: String = text.chars().take(PREVIEW).collect();
    if shown.len() < text.len() {
        shown.push_str("\n…");
    }
    let fence = "`".repeat(3.max(1 + shown.split(|c| c != '`').map(str::len).max().unwrap_or_default()));
    format!("{fence}\n{shown}\n{fence}")
}

fn separator(id: &str) -> &'static str {
    MODES.iter().find(|(known, ..)| *known == id).map_or("", |(_, _, separator)| separator)
}

fn show(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let text = ui::text(state, "text");
    let result: Result<Vec<Value>, String> = match state["problem"].as_str() {
        Some(problem) => Err(problem.to_owned()),
        None => MODES
            .iter()
            .map(|(id, title, separator)| {
                let converted = vertical(text, separator)?;
                let actions = vec![
                    view.action("Paste in Active App", "paste", *id),
                    view.action("Copy to Clipboard", "take", *id),
                    view.action("Read Text Again", "refresh", Value::Null),
                ];
                let markdown = format!("**Result**\n\n{}\n\n**Text from {}**\n\n{}", block(&converted), ui::text(state, "source"), block(text));
                Ok(with_panel(ui::list_item(id, title, "", None, actions), &markdown, &[]))
            })
            .collect(),
    };
    let detail = result.is_ok();
    let rows = result.unwrap_or_else(|problem| {
        let actions = [view.action("Read Text Again", "refresh", Value::Null)];
        vec![ui::empty("List.EmptyView", "No text to convert", &problem, &actions)]
    });
    let root = ui::node("List", json!({"isShowingDetail": detail, "searchBarPlaceholder": "Choose a separator"}), rows);
    view.finish(state, "Japanese Vertical Text", root)
}

async fn read(ctx: &ExtensionContext, state: &mut Value) {
    *state = match input(ctx).await {
        Ok((text, source)) => json!({"text": text, "source": source}),
        Err(problem) => json!({"problem": problem}),
    };
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == RUN {
        read(ctx, state).await;
    } else if op == ACT {
        if let Some((verb, data)) = ui::route(state, payload) {
            if let Some(done) = common(ctx, &verb, &data).await {
                return done;
            }
            let converted = |state: &Value| vertical(ui::text(state, "text"), separator(data.as_str().unwrap_or_default()));
            match verb.as_str() {
                "paste" => return paste(ctx, &converted(state)?).await,
                "take" => return ui::copy_text(ctx, &converted(state)?, "Copied").await,
                "refresh" => read(ctx, state).await,
                _ => {}
            }
        }
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_lines_around_the_text_are_dropped() {
        for (raw, expected) in [
            ("", ""), (" \t", ""), ("\n \n", ""), ("\n\nA", "A"), ("A\n  \n ", "A"), (" \nA\n\nB\n", "A\n\nB"),
            ("縦\r\n書き\r\n", "縦\n書き"),
        ] {
            assert_eq!(trimmed(raw), expected, "{raw:?}");
        }
    }

    #[test]
    fn columns_go_from_right_to_left() {
        for (raw, separator, expected) in [
            ("", "", ""),
            ("AB\nCD", "", "C A \nD B "),
            ("Aあ", "", "A \nあ"),
            ("AB\nC", "", "C A \n  B "),
            ("あい\nう", "", "うあ\n  い"),
            ("A\nB\nC", " ", "C  B  A "),
            ("A\nB", "\t", "B \tA "),
            ("春\n\n秋", "", "秋  春"),
            ("👨‍👩‍👧‍👦🇯🇵", "", "👨‍👩‍👧‍👦\n🇯🇵"),
            ("か\u{3099}Ж", "", "か\u{3099}\nЖ"),
        ] {
            assert_eq!(vertical(raw, separator).as_deref(), Ok(expected), "{raw:?}");
        }
        let uneven = format!("{}{}", "あ".repeat(50_000), "\nい".repeat(50_000));
        assert!(vertical(&uneven, "").is_err());
    }

    #[test]
    fn previews_cannot_be_broken_by_the_text() {
        assert_eq!(block("a```b"), "````\na```b\n````");
        assert_eq!(block("x"), "```\nx\n```");
        assert!(block(&"字".repeat(PREVIEW + 1)).ends_with("字\n…\n```"));
    }
}