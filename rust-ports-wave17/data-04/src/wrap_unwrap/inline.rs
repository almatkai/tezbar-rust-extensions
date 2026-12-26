//! Code spans and links that no line break may split: a placeholder without spaces takes their
//! place while the words are laid out.
use super::lines::SPACE;
use regex::{Captures, Regex};
use std::sync::LazyLock;

/// Private use characters: around the number of a placeholder, and in front of either sign when it
/// was already in the text.
const HOLD: char = '\u{e000}';
const ESCAPE: char = '\u{e001}';

/// In this order: code spans, links, links by reference, addresses.
static KEPT: LazyLock<[Regex; 6]> = LazyLock::new(|| {
    [
        r"(?s)``.*?``".to_owned(),
        r"`[^`\n]+?`".to_owned(),
        r"\[(?:[^\[\]]|\[[^\[\]]*\])*\]\((?:[^()]|\([^()]*\))*\)".to_owned(),
        r"\[(?:[^\[\]]|\[[^\[\]]*\])*\]\[[^\]]*?\]".to_owned(),
        format!(r"<(?:https?://|mailto:)[^>{SPACE}]+>"),
        format!(r"<[^{SPACE}@<>]+@[^{SPACE}@<>]+>"),
    ]
    .map(|pattern| Regex::new(&pattern).expect("a fixed pattern"))
});
static HELD: LazyLock<Regex> = LazyLock::new(|| Regex::new("\u{e000}([0-9]+)\u{e000}").expect("a fixed pattern"));

pub fn protect(text: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            HOLD => out.extend([ESCAPE, '0']),
            ESCAPE => out.extend([ESCAPE, '1']),
            _ => out.push(c),
        }
    }
    let mut held = vec![];
    for pattern in KEPT.iter() {
        out = pattern
            .replace_all(&out, |found: &Captures| {
                held.push(found[0].to_owned());
                format!("{HOLD}{}{HOLD}", held.len() - 1)
            })
            .into_owned();
    }
    (out, held)
}

/// Puts the held parts back. A link can hold a code span that was taken out before it, so a part
/// only holds parts with a smaller number.
fn release(text: &str, held: &[String]) -> String {
    HELD.replace_all(text, |found: &Captures| {
        let number: usize = found[1].parse().unwrap_or(usize::MAX);
        held.get(number).map_or_else(|| found[0].to_owned(), |part| release(part, &held[..number]))
    })
    .into_owned()
}

pub fn restore(text: &str, held: &[String]) -> String {
    let text = if held.is_empty() { text.to_owned() } else { release(text, held) };
    if !text.contains(ESCAPE) {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        match (c, rest.peek()) {
            (ESCAPE, Some('0')) => out.push(HOLD),
            (ESCAPE, Some('1')) => out.push(ESCAPE),
            _ => {
                out.push(c);
                continue;
            }
        }
        rest.next();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_comes_back() {
        for (text, parts) in [
            ("plain", 0), ("a `b c` ``d `e` f`` g", 2), ("[`code x`](https://a.example/(b c)) end", 2), ("[a [b] c][d e]", 1), ("<https://a.example> <x@example.com>", 2),
            ("\u{e000}0\u{e000} \u{e001}1 `x y`", 1), ("[open](x `tick", 0),
        ] {
            let (words, held) = protect(text);
            assert_eq!((held.len(), restore(&words, &held).as_str()), (parts, text));
        }
        assert_eq!(protect("[`code x`](u v)").0.split(' ').count(), 1);
    }
}
