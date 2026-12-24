//! Clean Agent Text: takes frames, pipes and padding of a terminal program out of copied text.
use crate::shared;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const LIMIT: usize = 8 * 1024 * 1024;

/// Box drawing characters and block elements.
fn boxy(c: char) -> bool {
    ('\u{2500}'..='\u{259f}').contains(&c)
}

fn pipe(c: char) -> bool {
    matches!(c, '|' | '¦' | '│' | '┃' | '║' | '╎' | '╏' | '╽' | '╿' | '┆' | '┇' | '┊' | '┋' | '▌' | '▍' | '▎' | '▏' | '▐' | '▕')
}

fn blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{b}' | '\u{c}' | '\u{a0}')
}

/// The line without a frame at either end. One blank next to a frame belongs to the frame; all
/// other indentation stays.
fn unframed(line: &str) -> &str {
    let inside = line.trim_start_matches(blank);
    let content = inside.trim_start_matches(pipe);
    let line = if content.len() < inside.len() { content.strip_prefix(blank).unwrap_or(content) } else { line };
    let inside = line.trim_end_matches(blank);
    let content = inside.trim_end_matches(pipe);
    if content.len() < inside.len() { content.strip_suffix(blank).unwrap_or(content) } else { inside }
}

fn looks_like_code(lines: &[String]) -> bool {
    const WORDS: &[&str] = &["def", "class", "return", "function", "const", "let", "var", "import", "package", "namespace", "async", "await"];
    let (mut code, mut prose) = (0, 0);
    for line in lines.iter().map(|line| line.trim()).filter(|line| !line.is_empty()) {
        if line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|word| WORDS.contains(&word)) {
            code += 2;
        }
        if line.contains(['{', '}', '(', ')', ';', '=', '<', '>']) {
            code += 1;
        }
        if line.strip_suffix('"').unwrap_or(line).ends_with(['.', '!', '?']) {
            prose += 2;
        }
        if line.chars().count() > 80 {
            prose += 1;
        }
    }
    code > prose
}

/// Keeps the lines, without the indentation that all of them share.
fn as_code(lines: &[String]) -> String {
    let indent = |line: &String| line.chars().take_while(|c| c.is_whitespace()).count();
    let filled = |line: &&String| !line.trim().is_empty();
    let shared = lines.iter().filter(filled).map(indent).min().unwrap_or(0);
    let first = lines.iter().position(|line| filled(&line)).unwrap_or(0);
    let last = lines.iter().rposition(|line| filled(&line)).map_or(0, |at| at + 1);
    let cut = |line: &String| line.chars().skip(shared).collect::<String>();
    lines[first..last].iter().map(cut).collect::<Vec<_>>().join("\n")
}

/// Joins wrapped lines, so that only empty lines separate paragraphs.
fn as_text(lines: &[String]) -> String {
    let paragraphs = lines.split(|line| line.trim().is_empty()).filter(|lines| !lines.is_empty());
    let joined = paragraphs.map(|lines| lines.iter().flat_map(|line| line.split_whitespace()).collect::<Vec<_>>().join(" "));
    joined.collect::<Vec<_>>().join("\n\n")
}

/// The clean text and the mode that produced it.
fn clean(raw: &str, mode: &str) -> (String, &'static str) {
    let strip = |line: &str| unframed(line).chars().filter(|c| !boxy(*c)).collect::<String>().trim_end().to_owned();
    let lines: Vec<String> = raw.split('\n').map(strip).collect();
    let code = match mode {
        "code" => true,
        "text" => false,
        _ => looks_like_code(&lines),
    };
    if code { (as_code(&lines), "code") } else { (as_text(&lines), "text") }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let raw = shared::clipboard(ctx).await?;
    if raw.trim().is_empty() {
        return Err("There is no text on the clipboard. Copy some terminal output first.".into());
    }
    if raw.len() > LIMIT {
        return Err("The clipboard text is too large. The limit is 8 MB.".into());
    }
    let mode = ui::text(&payload["preferences"], "mode").to_owned();
    let (cleaned, mode) = tokio::task::spawn_blocking(move || clean(&raw, &mode)).await.map_err(|_| "The text could not be cleaned")?;
    if cleaned.is_empty() {
        return Err("Only frame characters were found, so the clipboard was not changed".into());
    }
    shared::copy(ctx, &cleaned).await?;
    Ok(sdk::no_view(&format!("Cleaned clipboard ({mode})")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_go_and_wrapped_prose_is_joined() {
        let raw = "╭──────────────╮\n│ Hello wide   │\n│ мир 👋.      │\n│              │\n│ Next one.    │\n╰──────────────╯";
        assert_eq!(clean(raw, "auto"), ("Hello wide мир 👋.\n\nNext one.".into(), "text"));
    }

    #[test]
    fn code_keeps_its_own_indentation() {
        let raw = "  │ fn main() {\n  │     let x = 1;\n  │ }\n";
        assert_eq!(clean(raw, "auto"), ("fn main() {\n    let x = 1;\n}".into(), "code"));
        assert_eq!(clean("    a\n\n      b\n\n", "code").0, "a\n\n  b");
        assert_eq!(clean("\u{a0}\u{a0}é\n\u{a0}\u{a0}\u{a0}ю", "code").0, "é\n\u{a0}ю");
    }

    #[test]
    fn inner_pipes_stay() {
        assert_eq!(clean("| a | b |", "code").0, "a | b");
        assert_eq!(clean("ls | grep x", "text").0, "ls | grep x");
        assert_eq!(clean("║║", "auto").0, "");
        assert_eq!(clean("", "auto").0, "");
    }
}