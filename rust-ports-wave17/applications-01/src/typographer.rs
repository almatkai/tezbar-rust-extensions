//! Typographer: corrects quotes, dashes, spaces and signs in the selected text, without a network.
//!
//! Text is handled as a list of characters. Parts that must stay as they are (HTML tags, code, web
//! and mail addresses) are taken out first and one placeholder character keeps their place.
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const LIMIT: usize = 1024 * 1024;
const KEPT: char = '\u{E000}';
const NBSP: char = '\u{A0}';

/// Signs with the names HTML has for them.
const ENTITIES: &[(char, &str)] = &[
    (NBSP, "nbsp"), ('«', "laquo"), ('»', "raquo"), ('“', "ldquo"), ('”', "rdquo"), ('„', "bdquo"), ('‘', "lsquo"), ('’', "rsquo"),
    ('‚', "sbquo"), ('‹', "lsaquo"), ('›', "rsaquo"), ('–', "ndash"), ('—', "mdash"), ('…', "hellip"), ('©', "copy"), ('®', "reg"),
    ('™', "trade"), ('°', "deg"), ('±', "plusmn"), ('×', "times"), ('½', "frac12"), ('¼', "frac14"), ('¾', "frac34"), ('≠', "ne"),
    ('≤', "le"), ('≥', "ge"), ('≅', "cong"), ('←', "larr"), ('→', "rarr"), ('§', "sect"), ('¶', "para"), ('€', "euro"), ('−', "minus"),
];

struct Language {
    outer: (char, char),
    inner: (char, char),
    dash: char,
    /// A no-break space stands inside the outer quotes and before `; : ! ?`.
    french: bool,
}

fn language(code: &str) -> Language {
    let (outer, inner, dash) = match code {
        "be" | "ca" | "el" | "es" | "it" => (('«', '»'), ('“', '”'), '—'),
        "bg" => (('„', '“'), ('’', '’'), '–'),
        "cs" | "de" | "sk" | "sl" => (('„', '“'), ('‚', '‘'), '–'),
        "da" => (('»', '«'), ('›', '‹'), '–'),
        "en-GB" => (('‘', '’'), ('“', '”'), '–'),
        "et" => (('„', '“'), ('«', '»'), '–'),
        "fi" | "sv" => (('”', '”'), ('’', '’'), '–'),
        "fr" => (('«', '»'), ('‹', '›'), '—'),
        "hu" => (('„', '”'), ('»', '«'), '–'),
        "lv" => (('«', '»'), ('„', '“'), '—'),
        "nl" => (('‘', '’'), ('“', '”'), '–'),
        "no" => (('«', '»'), ('’', '’'), '–'),
        "pl" => (('„', '”'), ('«', '»'), '–'),
        "ro" => (('„', '”'), ('«', '»'), '—'),
        "ru" | "uk" => (('«', '»'), ('„', '“'), '—'),
        "sr" => (('„', '”'), ('’', '’'), '–'),
        _ => (('“', '”'), ('‘', '’'), '—'),
    };
    Language { outer, inner, dash, french: code == "fr" }
}

fn starts(text: &[char], at: usize, word: &str) -> bool {
    let mut index = at;
    word.chars().all(|c| {
        let same = text.get(index).is_some_and(|given| given.eq_ignore_ascii_case(&c));
        index += 1;
        same
    })
}

fn find(text: &[char], from: usize, word: &str) -> Option<usize> {
    (from..text.len()).find(|at| starts(text, *at, word)).map(|at| at + word.chars().count())
}

/// The end of a part beginning at `at` that must not be changed.
fn protected(text: &[char], at: usize) -> Option<usize> {
    let c = text[at];
    if c == KEPT {
        return Some(at + 1);
    }
    if c == '<' {
        if starts(text, at, "<!--") {
            return Some(find(text, at, "-->").unwrap_or(text.len()));
        }
        if !text.get(at + 1).is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '/' | '!')) {
            return None;
        }
        // A tag is short. Without this limit, many open brackets would each look through the whole text.
        let end = find(&text[..text.len().min(at + 10_000)], at, ">")?;
        for (open, close) in [("<pre", "</pre>"), ("<code", "</code>"), ("<script", "</script>"), ("<style", "</style>")] {
            let whole = text.get(at + open.len()).is_some_and(|c| !c.is_alphanumeric());
            if whole && starts(text, at, open) {
                return Some(find(text, end, close).unwrap_or(end));
            }
        }
        return Some(end);
    }
    if c == '`' {
        let fence = if starts(text, at, "```") { "```" } else { "`" };
        let end = find(text, at + fence.len(), fence)?;
        let one_line = fence.len() == 3 || !text[at..end].contains(&'\n');
        return one_line.then_some(end);
    }
    let begins = at == 0 || !text[at - 1].is_alphanumeric();
    if !begins {
        return None;
    }
    let stop = |c: &char| c.is_whitespace() || matches!(*c, '<' | '>' | '"' | '«' | '»' | '“' | '”' | KEPT);
    let mut end = at + text[at..].iter().position(stop).unwrap_or(text.len() - at);
    let address = ["http://", "https://", "ftp://", "mailto:", "www."].iter().any(|head| starts(text, at, head));
    let mail = || {
        let word = &text[at..end];
        word.iter().position(|c| *c == '@').is_some_and(|sign| sign > 0 && word[sign..].contains(&'.'))
    };
    if !address && !mail() {
        return None;
    }
    // Signs at the end belong to the sentence.
    while end > at && matches!(text[end - 1], '.' | ',' | ';' | ':' | '!' | '?' | ')' | '\'') {
        end -= 1;
    }
    (end > at).then_some(end)
}

fn set_aside(text: &[char]) -> (Vec<char>, Vec<Vec<char>>) {
    let (mut rest, mut kept, mut at) = (vec![], vec![], 0);
    while at < text.len() {
        if let Some(end) = protected(text, at).filter(|end| *end > at) {
            kept.push(text[at..end].to_vec());
            rest.push(KEPT);
            at = end;
        } else {
            rest.push(text[at]);
            at += 1;
        }
    }
    (rest, kept)
}

/// Turns names and numbers of known signs into the signs. Others, such as `&lt;`, stay.
fn decode(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let sign = rest[1..].find(';').filter(|length| *length <= 8).and_then(|length| {
            let name = &rest[1..=length];
            let known = match name.strip_prefix('#') {
                Some(digits) => {
                    let code = digits.strip_prefix(['x', 'X']).map_or_else(|| digits.parse().ok(), |hex| u32::from_str_radix(hex, 16).ok());
                    ENTITIES.iter().find(|(sign, _)| code == Some(u32::from(*sign)))
                }
                None => ENTITIES.iter().find(|(_, known)| *known == name),
            };
            known.map(|(sign, _)| (*sign, length + 2))
        });
        let (sign, used) = sign.unwrap_or(('&', 1));
        out.push(sign);
        rest = &rest[used..];
    }
    out + rest
}

fn space(c: char) -> bool {
    matches!(c, ' ' | NBSP)
}

/// Runs of spaces inside a line, spaces at its end, and spaces before or missing after signs.
fn spaces(text: &[char], language: &Language) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut indent = true;
    for (at, &c) in text.iter().enumerate() {
        let next = text.get(at + 1).copied();
        if c == '\n' {
            while out.last().is_some_and(|c| space(*c) || *c == '\t') {
                out.pop();
            }
            // At most one empty line.
            if !out.ends_with(&['\n', '\n']) {
                out.push(c);
            }
            indent = true;
            continue;
        }
        if space(c) {
            if indent || !out.last().is_some_and(|c| space(*c)) {
                out.push(c);
            }
            continue;
        }
        // "word ," but not ":)" or ".5"
        let closes = matches!(c, ',' | '.' | ';' | ':' | '!' | '?') && next.is_none_or(|next| next.is_whitespace() || matches!(next, '.' | '!' | '?'));
        if closes && !indent && out.last().is_some_and(|c| space(*c)) {
            out.pop();
            if language.french && matches!(c, ';' | ':' | '!' | '?') {
                out.push(NBSP);
            }
        }
        let doubled = matches!(c, ',' | ';' | ':') && out.last() == Some(&c) && next != Some(c);
        if !doubled {
            out.push(c);
        }
        let before = at.checked_sub(1).and_then(|at| text.get(at)).is_some_and(|c| c.is_alphabetic());
        if matches!(c, ',' | ';' | '!' | '?') && before && next.is_some_and(char::is_alphabetic) {
            out.push(' ');
        }
        indent = indent && c == '\t';
    }
    out
}

/// Signs people write with several characters.
fn signs(text: &[char]) -> Vec<char> {
    const SIGNS: &[(&str, char)] = &[
        ("(tm)", '™'), ("(c)", '©'), ("(с)", '©'), ("(r)", '®'), ("+-", '±'), ("!=", '≠'), ("<=", '≤'), (">=", '≥'), ("~=", '≅'),
        ("->", '→'), ("<-", '←'), ("1/2", '½'), ("1/4", '¼'), ("3/4", '¾'),
    ];
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let before = at.checked_sub(1).map(|at| text[at]);
        if text[at] == '.' && before != Some('.') {
            let dots = text[at..].iter().take_while(|c| **c == '.').count();
            if (3..=4).contains(&dots) {
                out.push('…');
                at += dots;
                continue;
            }
        }
        let sign = SIGNS.iter().find(|(word, _)| starts(text, at, word)).filter(|(word, _)| {
            let after = text.get(at + word.chars().count()).copied();
            // Not a part of something longer, such as "-->", "<=>", "11/25" or "1/2/2027".
            let part = |c: char| match word.as_bytes()[0] {
                b'1' | b'3' => c.is_alphanumeric() || matches!(c, '/' | '.' | ','),
                b'(' => c.is_alphanumeric(),
                _ => matches!(c, '-' | '=' | '<' | '>' | '+' | '!' | '~'),
            };
            let fraction = word.contains('/');
            let after_number = fraction && after.is_some_and(|c| matches!(c, '.' | ',')) && !text.get(at + 4).is_some_and(|c| c.is_ascii_digit());
            !before.is_some_and(part) && (after_number || !after.is_some_and(part))
        });
        if let Some((word, sign)) = sign {
            out.push(*sign);
            at += word.chars().count();
            continue;
        }
        // 10x15, also with the Cyrillic letter
        let digit = |c: Option<&char>| c.is_some_and(char::is_ascii_digit);
        if matches!(text[at], 'x' | 'X' | 'х' | 'Х') && at > 0 && digit(text.get(at - 1)) && digit(text.get(at + 1)) && !hexadecimal(text, at) {
            out.push('×');
        } else {
            out.push(text[at]);
        }
        at += 1;
    }
    out
}

fn hexadecimal(text: &[char], at: usize) -> bool {
    text[at - 1] == '0' && (at < 2 || !text[at - 2].is_ascii_digit())
}

fn is_dash(c: char) -> bool {
    matches!(c, '-' | '–' | '—')
}

fn dashes(text: &[char], language: &Language) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let run = text[at..].iter().take_while(|c| is_dash(**c)).count();
        let after = text.get(at + run).copied();
        if (1..=2).contains(&run) && out.last().is_some_and(|c| space(*c)) && after.is_some_and(space) {
            let word_before = out.iter().rev().find(|c| !space(**c)).is_some_and(|c| !matches!(c, '\n' | '\t'));
            // A dash between numbers can be a minus.
            let number = |c: Option<&char>| c.is_some_and(char::is_ascii_digit);
            let sum = number(out.iter().rev().find(|c| !space(**c))) && number(text.get(at + run + 1));
            if word_before && !sum {
                out.pop();
                out.extend([NBSP, language.dash, ' ']);
                at += run + 1;
                continue;
            }
        }
        if run == 1 && years(text, at) {
            out.push(if language.dash == '—' && language.outer.0 == '«' { '—' } else { '–' });
            at += 1;
            continue;
        }
        out.push(text[at]);
        at += 1;
    }
    out
}

/// "1941-1945": two years in the right order.
fn years(text: &[char], at: usize) -> bool {
    let year = |from: Option<usize>| {
        let digits: String = text.get(from?..from? + 4)?.iter().collect();
        digits.parse::<u32>().ok().filter(|year| digits.is_ascii() && (1000..=2100).contains(year))
    };
    let plain = |c: Option<&char>| !c.is_some_and(|c| c.is_alphanumeric() || is_dash(*c));
    let before = year(at.checked_sub(4));
    let after = year(Some(at + 1));
    let edges = plain(at.checked_sub(5).and_then(|at| text.get(at))) && plain(text.get(at + 5));
    edges && before.zip(after).is_some_and(|(before, after)| before < after)
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '«' | '»' | '“' | '”' | '„')
}

/// Pairs the quotes of a line and writes them the way the language does. A quote without a partner,
/// such as the sign for inches, stays.
fn quotes(line: &[char], language: &Language) -> Vec<char> {
    let mut open: Vec<usize> = vec![];
    let mut pairs: Vec<(usize, usize, usize)> = vec![];
    for (at, &c) in line.iter().enumerate() {
        if !is_quote(c) {
            continue;
        }
        let before = at.checked_sub(1).map(|at| line[at]);
        let after = line.get(at + 1).copied();
        let follows_open = at.checked_sub(1).is_some_and(|at| open.last() == Some(&at));
        let fresh = follows_open || before.is_none_or(|c| c.is_whitespace() || is_dash(c) || matches!(c, '(' | '[' | '{' | '/' | '=' | KEPT));
        let can_open = fresh && after.is_some_and(|c| !c.is_whitespace() || (matches!(line[at], '«') && language.french));
        let can_close = !follows_open && before.is_some_and(|c| !c.is_whitespace() || (matches!(line[at], '»') && language.french)) && !matches!(before, Some('(' | '[' | '{'));
        if can_close && !open.is_empty() && !(can_open && before != Some(KEPT)) {
            if let Some(start) = open.pop() {
                pairs.push((start, at, open.len()));
            }
        } else if can_open {
            open.push(at);
        }
    }
    let mut out = line.to_vec();
    for (start, end, depth) in &pairs {
        // A quote that never closed must not count as a level.
        let depth = depth.saturating_sub(open.partition_point(|lost| lost < start));
        let (left, right) = if depth % 2 == 0 { language.outer } else { language.inner };
        (out[*start], out[*end]) = (left, right);
    }
    if !language.french {
        return out;
    }
    let starts: HashSet<usize> = pairs.iter().map(|(start, ..)| *start).collect();
    let ends: HashSet<usize> = pairs.iter().map(|(_, end, _)| *end).collect();
    let mut padded = Vec::with_capacity(out.len() + 2 * pairs.len());
    for (at, &c) in out.iter().enumerate() {
        let inside = space(c) && (at.checked_sub(1).is_some_and(|at| starts.contains(&at)) || ends.contains(&(at + 1)));
        if inside {
            continue;
        }
        if ends.contains(&at) {
            padded.push(NBSP);
        }
        padded.push(c);
        if starts.contains(&at) {
            padded.push(NBSP);
        }
    }
    padded
}

fn apostrophes(text: &mut [char]) {
    for at in 1..text.len().saturating_sub(1) {
        if text[at] == '\'' && text[at - 1].is_alphabetic() && text[at + 1].is_alphabetic() {
            text[at] = '’';
        }
    }
}

/// Keeps short words with the next word, signs such as § with their number, and a short last word
/// with the word before it.
fn joins(line: &mut [char]) {
    for at in 0..line.len() {
        if line[at] != ' ' {
            continue;
        }
        let word = line[..at].iter().rev().take_while(|c| c.is_alphabetic() || **c == '’').count();
        let edge = at.checked_sub(word + 1).is_none_or(|at| line[at].is_whitespace() || matches!(line[at], '(' | '«' | '„' | '“' | '‘' | '»' | '”'));
        let next = line.get(at + 1).copied();
        let short = (1..=2).contains(&word) && edge && next.is_some_and(|c| c.is_alphanumeric() || is_quote(c) || c == '‘');
        let sign = at > 0 && matches!(line[at - 1], '№' | '§' | '¶') && next.is_some_and(|c| c.is_ascii_digit());
        let tail = line[at + 1..].iter().take_while(|c| c.is_alphabetic()).count();
        let after = &line[at + 1 + tail..];
        let last = (1..=3).contains(&tail) && word > 0 && !after.is_empty() && after.iter().all(|c| matches!(c, '.' | '!' | '?' | '…'));
        if short || sign || last {
            line[at] = NBSP;
        }
    }
}

fn typograph(source: &str, code: &str, entities: &str) -> String {
    let language = language(code);
    let windows = source.contains("\r\n");
    let source = source.replace("\r\n", "\n");
    // Spaces around the selection join it to the text beside it.
    let body = source.trim();
    let start = source.len() - source.trim_start().len();
    let (head, tail) = (&source[..start], &source[start + body.len()..]);

    let whole: Vec<char> = body.chars().collect();
    let (rest, kept) = set_aside(&whole);
    let rest: Vec<char> = decode(&rest.into_iter().collect::<String>()).chars().collect();
    let text = dashes(&signs(&spaces(&rest, &language)), &language);
    let mut lines: Vec<Vec<char>> = text.split(|c| *c == '\n').map(|line| quotes(line, &language)).collect();
    for line in &mut lines {
        apostrophes(line);
        joins(line);
    }
    let mut kept = kept.into_iter();
    let mut out = String::with_capacity(source.len() + 16);
    out.push_str(head);
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        for &c in line {
            let known = ENTITIES.iter().find(|(sign, _)| *sign == c);
            match (c, entities, known) {
                (KEPT, ..) => out.extend(kept.next().unwrap_or_default()),
                (_, "digit", Some(_)) => out.push_str(&format!("&#{};", u32::from(c))),
                (_, "name", Some((_, name))) => out.push_str(&format!("&{name};")),
                _ => out.push(c),
            }
        }
    }
    out.push_str(tail);
    if windows { out.replace('\n', "\r\n") } else { out }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    const NOTHING: &str = "No text is selected. Select some text in another app and try again.";
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.map_err(|_| NOTHING)?;
    let selected = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned();
    if selected.trim().is_empty() {
        return Err(NOTHING.into());
    }
    if selected.len() > LIMIT {
        return Err("The selected text is too long. Select at most 1 MB.".into());
    }
    let preferences = &payload["preferences"];
    let (code, entities) = (ui::text(preferences, "LANGUAGE").to_owned(), ui::text(preferences, "HTML_ENTITIES").to_owned());
    let source = selected.clone();
    let better = tokio::task::spawn_blocking(move || typograph(&source, &code, &entities)).await.map_err(|_| "The text could not be corrected")?;
    if better == selected {
        return Ok(sdk::no_view("Nothing to correct"));
    }
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": better})).await?;
    ui::checked(reply, "Tezbar could not paste the text")?;
    Ok(sdk::no_view("Text corrected"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No-break spaces are shown as `_`.
    fn shown(source: &str, language: &str) -> String {
        typograph(source, language, "default").replace(NBSP, "_")
    }

    #[test]
    fn quotes_follow_the_language() {
        let source = "He said: \"See \"Hamlet\" tonight\"";
        assert_eq!(shown(source, "en-US"), "He_said: “See ‘Hamlet’ tonight”");
        assert_eq!(shown(source, "en-GB"), "He_said: ‘See “Hamlet” tonight’");
        assert_eq!(shown(source, "de"), "He_said: „See ‚Hamlet‘ tonight“");
        assert_eq!(shown("«Мир», \"Дом\"", "ru"), "«Мир», «Дом»");
        assert_eq!(shown("dire \"oui\"", "fr"), "dire «_oui_»");
        assert_eq!(shown("dire « oui »", "fr"), "dire «_oui_»");
        assert_eq!(shown("a 17\" screen", "en-US"), "a_17\" screen");
        assert_eq!(shown("\"open and \"closed\"", "en-US"), "\"open and “closed”");
        assert_eq!(shown("<b>\"bold\"</b>", "ru"), "<b>«bold»</b>");
        assert_eq!(shown("(\"yes\")", "ru"), "(«yes»)");
    }

    #[test]
    fn dashes_and_years() {
        assert_eq!(shown("Москва - столица", "ru"), "Москва_— столица");
        assert_eq!(shown("Berlin -- Stadt", "de"), "Berlin_– Stadt");
        assert_eq!(shown("in 1941-1945, tel. 1234-5678", "en-US"), "in_1941–1945, tel. 1234-5678");
        assert_eq!(shown("- first\n- second", "ru"), "- first\n- second");
        assert_eq!(shown("5 - 3 and well-known", "en-US"), "5 - 3 and well-known");
    }

    #[test]
    fn signs_and_spaces() {
        assert_eq!(shown("wait...  (c) 2027 , +-5 , 1/2 cup , 10x15 , a->b", "en-US"), "wait… © 2027, ±5, ½ cup, 10×15, a→b");
        assert_eq!(shown("1/2/2027 0x10 11/25 --> <=>", "en-US"), "1/2/2027 0x10 11/25 --> <=>");
        assert_eq!(shown("one,two  three ;four :) .NET", "en-US"), "one, two three ;four :) .NET");
        assert_eq!(shown("a\n\n\n\nb  \nc", "en-US"), "a\n\nb\nc");
        assert_eq!(shown("vraiment ?", "fr"), "vraiment_?");
        assert_eq!(shown("don't в доме № 5 и он.", "ru"), "don’t в_доме №_5 и_он.");
    }

    #[test]
    fn code_and_addresses_stay() {
        for text in ["see https://a.example/x,y?q=\"1\"...", "`a -> \"b\"`", "<a href=\"x\">", "<code>\"a\" - 1/2</code>", "me@a.example", "<!-- \"x\" -->"] {
            let result = shown(text, "ru");
            let body = text.trim_start_matches("see ").trim_end_matches("...").trim_end_matches("\"1\"");
            assert!(result.contains(body), "{text} became {result}");
        }
    }

    #[test]
    fn entities_go_both_ways() {
        assert_eq!(typograph("\"Apple\" &lt; 1", "ru", "name"), "&laquo;Apple&raquo; &lt; 1");
        assert_eq!(typograph("\"Apple\"", "ru", "digit"), "&#171;Apple&#187;");
        assert_eq!(shown("&laquo;A&raquo; &#8212; b &#x2014; c &amp; &bogus; &", "ru"), "«A»_— b_— c &amp; &bogus; &");
    }

    #[test]
    fn odd_input_survives() {
        assert_eq!(typograph("  word ", "ru", "default"), "  word ");
        assert_eq!(typograph("a\r\nb", "ru", "default"), "a\r\nb");
        assert_eq!(typograph("\u{E000}\"x\"\u{E000}", "ru", "default"), "\u{E000}«x»\u{E000}");
        for text in ["", "\"", "'", "<", "&", "-", "…", "👩‍💻 \"👍\"", "&#99999999999;", "0x", "1-", "`", "\"\"\"\"", "@.", "&é;", "&#x;"] {
            for code in ["ru", "fr", "en-US", ""] {
                typograph(text, code, "name");
            }
        }
        for code in ["ru", "fr"] {
            assert!(typograph(&"\"слово\" - 'x' ".repeat(1000), code, "default").contains("слово"));
        }
    }
}
