//! Markdown on the clipboard as an outline in Tana's paste format.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// The text inside `marker` at the start of `text`, and what comes after it. The end marker has to
/// follow a visible character and stand at the end of a word, so `snake_case_name` stays as it is.
fn span<'a>(text: &'a str, marker: &str) -> Option<(&'a str, &'a str)> {
    let body = &text[marker.len()..];
    if body.chars().next().is_none_or(char::is_whitespace) {
        return None;
    }
    let sign = marker.chars().next()?;
    // Enough tries for real text; a long row of stars should not take long.
    for (at, _) in body.match_indices(marker).take(64) {
        let (inner, after) = (&body[..at], &body[at + marker.len()..]);
        let before = inner.chars().next_back();
        let next = after.chars().next();
        let single = marker.len() > 1 || before != Some(sign) && next != Some(sign);
        let ends = next.is_none_or(|c| c.is_whitespace() || ".,!?;:)".contains(c));
        if single && ends && before.is_some_and(|c| !c.is_whitespace()) {
            return Some((inner, after));
        }
    }
    None
}

/// Bold becomes `**`, italic becomes `__`, whichever way the Markdown marks them.
fn inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut rest = text;
    // An underscore inside a word is part of the word.
    let mut in_word = false;
    while let Some(c) = rest.chars().next() {
        if c != '*' && c != '_' {
            out.push(c);
            rest = &rest[c.len_utf8()..];
            in_word = c.is_alphanumeric();
            continue;
        }
        let marker = &rest[..if rest[1..].starts_with(c) { 2 } else { 1 }];
        match span(rest, marker).filter(|_| c == '*' || !in_word) {
            Some((inner, after)) => {
                let tana = if marker.len() == 2 { "**" } else { "__" };
                out.extend([tana, &inline(inner), tana]);
                rest = after;
            }
            None => {
                out.push_str(marker);
                rest = &rest[marker.len()..];
            }
        }
    }
    out
}

/// The level and the text of a heading.
fn heading(line: &str) -> Option<(usize, &str)> {
    let text = line.trim_start_matches('#');
    let level = line.len() - text.len();
    (level > 0 && text.starts_with(char::is_whitespace)).then(|| (level, text.trim()))
}

/// The indentation and the text of a list item.
fn item(line: &str) -> Option<(usize, &str)> {
    let text = line.trim_start();
    let indent = line[..line.len() - text.len()].chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
    let rest = text.strip_prefix(['-', '*']).or_else(|| {
        let digits = text.trim_start_matches(|c: char| c.is_ascii_digit());
        if digits.len() < text.len() { digits.strip_prefix('.') } else { None }
    })?;
    rest.starts_with(char::is_whitespace).then(|| (indent, rest.trim()))
}

fn convert(markdown: &str) -> String {
    let mut out = String::from("%%tana%%");
    let mut add = |depth: usize, mark: &str, text: &str| {
        out.push('\n');
        // Nobody nests this deep, but a damaged text might.
        out.push_str(&"  ".repeat(depth.min(100)));
        out.extend(["- ", mark, &inline(text)]);
    };
    // The levels of the open headings, and the indentations of the open list.
    let (mut headings, mut lists): (Vec<usize>, Vec<usize>) = (vec![], vec![]);
    for line in markdown.lines().filter(|line| !line.trim().is_empty()) {
        if let Some((level, text)) = heading(line.trim()) {
            headings.retain(|open| *open < level);
            lists.clear();
            add(headings.len(), "!! ", text);
            headings.push(level);
        } else if let Some((indent, text)) = item(line) {
            while lists.last().is_some_and(|open| indent < *open) {
                lists.pop();
            }
            let deeper = match lists.last() {
                None => true,
                Some(0) => indent > 0,
                Some(open) => indent >= open + 2,
            };
            if deeper {
                lists.push(indent);
            }
            add(headings.len() + lists.len() - 1, "", text);
        } else {
            lists.clear();
            add(headings.len(), "", line.trim());
        }
    }
    out.replace("\\&", "&")
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let markdown = kit::clipboard(ctx).await?;
    if markdown.trim().is_empty() {
        return Err("The clipboard is empty. Copy some Markdown first.".into());
    }
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": convert(&markdown)})).await?;
    ui::checked(reply, "Tezbar could not paste the text")?;
    Ok(sdk::no_view("Pasted as a Tana Outline"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(markdown: &str, expected: &[&str]) {
        assert_eq!(convert(markdown), format!("%%tana%%\n{}", expected.join("\n")), "{markdown}");
    }

    #[test]
    fn headings_hold_what_follows() {
        check(
            "# Plan\r\nIntro\r\n\r\n## Now\n- a\n- b\n  - b1\nAfter\n## Later\nText\n# Other\n1. x\n   1. x1\n      1. x2\n2. y",
            &[
                "- !! Plan", "  - Intro", "  - !! Now", "    - a", "    - b", "      - b1", "    - After", "  - !! Later", "    - Text", "- !! Other",
                "  - x", "    - x1", "      - x2", "  - y",
            ],
        );
        check("## Глава 🚀\n#нет", &["- !! Глава 🚀", "  - #нет"]);
        check("### c\n# a", &["- !! c", "- !! a"]);
    }

    #[test]
    fn lists_nest_by_indentation() {
        check("- 1\n  - 2\n    - 3\n- 4", &["- 1", "  - 2", "    - 3", "- 4"]);
        check("* 1\n\t* 2\n\t\t* 3\n\t* 4", &["- 1", "  - 2", "    - 3", "  - 4"]);
        // One more space than a nested item is no new level, and a list can start indented.
        check("  - a\n   - b\n - c", &["- a", "- b", "- c"]);
        check("-not a list\n1.5 apples", &["- -not a list", "- 1.5 apples"]);
    }

    #[test]
    fn emphasis_is_written_the_way_of_tana() {
        for (from, to) in [
            ("**b** and __b__, *i* or _i_.", "**b** and **b**, __i__ or __i__."),
            ("**жирный *внутри* 🚀**!", "**жирный __внутри__ 🚀**!"),
            ("*a **b** c*", "__a **b** c__"),
            ("snake_case_name 2 * 3 * 4 _snake_case_", "snake_case_name 2 * 3 * 4 __snake_case__"),
            ("[x](http://a.b/c_d_e?p1=a&p2=b) R\\&D", "[x](http://a.b/c_d_e?p1=a&p2=b) R&D"),
            ("** no ** and *", "** no ** and *"),
        ] {
            check(from, &[&format!("- {to}")]);
        }
    }

    #[test]
    fn long_input_is_no_problem() {
        let stars = "*a".repeat(200_000);
        assert!(convert(&stars).len() >= stars.len());
        let deep: String = (0..3000).map(|n| format!("{}- x\n", "  ".repeat(n))).collect();
        assert_eq!(convert(&deep).lines().count(), 3001);
    }
}
