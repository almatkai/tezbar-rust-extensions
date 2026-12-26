//! Aleph Tools: niqqud, letter order and keyboard layout of the selected text.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const NOTHING: &str = "Select some text first, then run this command again.";
const LIMIT: usize = 1024 * 1024;

/// The keys of an English keyboard and what the same keys type in Hebrew.
const KEYS: [(char, char); 34] = [
    ('q', '/'), ('w', '׳'), ('e', 'ק'), ('r', 'ר'), ('t', 'א'), ('y', 'ט'), ('u', 'ו'), ('i', 'ן'), ('o', 'ם'), ('p', 'פ'),
    ('a', 'ש'), ('s', 'ד'), ('d', 'ג'), ('f', 'כ'), ('g', 'ע'), ('h', 'י'), ('j', 'ח'), ('k', 'ל'), ('l', 'ך'), (';', 'ף'),
    ('z', 'ז'), ('x', 'ס'), ('c', 'ב'), ('v', 'ה'), ('b', 'נ'), ('n', 'מ'), ('m', 'צ'), (',', 'ת'), ('.', 'ץ'),
    ('<', ','), ('>', '.'), ('\'', ','), ('(', ')'), (')', '('),
];

fn to_hebrew(text: &str) -> String {
    let key = |c: char| {
        let mut lower = c.to_lowercase();
        let lower = lower.next().filter(|_| lower.next().is_none()).unwrap_or(c);
        KEYS.iter().find(|(latin, _)| *latin == lower).map_or(c, |(_, hebrew)| *hebrew)
    };
    text.chars().map(key).collect()
}

fn to_latin(text: &str) -> String {
    let key = |c: char| match c {
        // Two keys type a comma; the original means the apostrophe.
        ',' => '\'',
        // Not the way back of `to_hebrew`, but what the original does.
        '>' => '.',
        _ => KEYS.iter().find(|(_, hebrew)| *hebrew == c).map_or(c, |(latin, _)| *latin),
    };
    text.chars().map(key).collect()
}

/// Everything from the first accent to the last point of the Hebrew block.
fn without_niqqud(text: &str) -> String {
    text.chars().filter(|c| !('\u{591}'..='\u{5c7}').contains(c)).collect()
}

/// Turns every line around by itself. Characters stay whole, also those that JavaScript splits in
/// two, and the line ends of Windows stay at the end.
fn reversed(text: &str) -> String {
    let turn = |line: &str| {
        let (line, end) = line.strip_suffix('\r').map_or((line, ""), |line| (line, "\r"));
        line.chars().rev().collect::<String>() + end
    };
    text.split('\n').map(turn).collect::<Vec<_>>().join("\n")
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let (change, done): (fn(&str) -> String, _) = match command {
        "remove" => (without_niqqud, "Removed niqqud"),
        "reverse" => (reversed, "Reversed text"),
        "to-hebrew" => (to_hebrew, "Converted to Hebrew"),
        "to-latin" => (to_latin, "Converted to Latin"),
        _ => return Err("Unknown command".into()),
    };
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.map_err(|_| NOTHING)?;
    let selected = reply.as_str().unwrap_or_else(|| kit::text(&reply, "text"));
    if selected.is_empty() {
        return Err(NOTHING.into());
    }
    if selected.len() > LIMIT {
        return Err("The selected text is too long. Select at most 1 MB.".into());
    }
    let result = change(selected);
    kit::copy_text(ctx, &result).await?;
    kit::paste(ctx, &result).await.map_err(|why| format!("{why}. The result is in the clipboard."))?;
    Ok(sdk::no_view(done))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn niqqud_is_removed_and_nothing_else() {
        assert_eq!(without_niqqud("שָׁלוֹם עוֹלָם"), "שלום עולם");
        assert_eq!(without_niqqud("שלום, hello 🙂 ׳״"), "שלום, hello 🙂 ׳״");
        assert_eq!(without_niqqud("\u{590}\u{591}\u{5c7}\u{5c8}א"), "\u{590}\u{5c8}א");
    }

    #[test]
    fn each_line_is_reversed() {
        assert_eq!(reversed("שלום\nabc"), "םולש\ncba");
        // A mark comes before its letter afterwards, as in the original.
        assert_eq!(reversed("ש\u{5b8}\u{5c1}ל"), "ל\u{5c1}\u{5b8}ש");
        assert_eq!(reversed("a🙂б"), "б🙂a");
        assert_eq!(reversed("ab\r\ncd\r\n"), "ba\r\ndc\r\n");
        assert_eq!(reversed("\n"), "\n");
    }

    #[test]
    fn latin_keys_become_hebrew() {
        assert_eq!(to_hebrew("akuo"), "שלום");
        assert_eq!(to_hebrew("AKUO Gukt"), "שלום עולא");
        assert_eq!(to_hebrew("q w;,.<>'/()\""), "/ ׳ףתץ,.,/)(\"");
        assert_eq!(to_hebrew("שָ 🙂 5\nя"), "שָ 🙂 5\nя");
    }

    #[test]
    fn hebrew_becomes_latin_keys() {
        assert_eq!(to_latin("שלום"), "akuo");
        assert_eq!(to_latin("/׳ףתץ,.>()\""), "qw;,.'>.)(\"");
        assert_eq!(to_latin("hello 🙂 שָ\n<"), "hello 🙂 aָ\n<");
    }
}
