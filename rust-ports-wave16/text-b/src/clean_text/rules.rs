//! The seven modifications, each from text to text.
use crate::hidden;

pub struct Options {
    /// `double`, `single`, `smart-double` or `smart-single`.
    pub quotes: String,
    /// What a run of white space becomes.
    pub space: String,
    pub crlf: bool,
    /// In lower case, without the text around them.
    pub abbreviations: Vec<String>,
}

pub fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}')
}

/// Every run of characters that `blank` accepts becomes one space.
fn squeeze(text: &str, space: &str, blank: impl Fn(char) -> bool) -> String {
    let (mut result, mut inside) = (String::with_capacity(text.len()), false);
    for c in text.chars() {
        let now = blank(c);
        if !now {
            result.push(c);
        } else if !inside {
            result.push_str(space);
        }
        inside = now;
    }
    result
}

pub fn normalize_whitespace(text: &str, options: &Options) -> String {
    squeeze(text, &options.space, is_space)
}

/// Line breaks, tabs, accents and whole emoji stay.
pub fn remove_invisible(text: &str, options: &Options) -> String {
    visible(text, &options.space)
}

fn visible(text: &str, space: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut result = String::with_capacity(text.len());
    for (c, hidden) in chars.iter().zip(hidden::marks(&chars)) {
        match c {
            _ if hidden => {}
            '\u{2028}' | '\u{2029}' => result.push('\n'),
            '\n' | '\r' | '\t' => result.push(*c),
            '\u{180e}' => result.push_str(space),
            c if c.is_control() => {}
            c if is_space(*c) => result.push_str(space),
            c => result.push(*c),
        }
    }
    result
}

pub fn line_breaks(text: &str, options: &Options) -> String {
    let plain = text.replace("\r\n", "\n").replace('\r', "\n");
    if options.crlf {
        plain.replace('\n', "\r\n")
    } else {
        plain
    }
}

pub fn single_paragraph(text: &str, options: &Options) -> String {
    let line = squeeze(visible(text, " ").trim(), &options.space, char::is_whitespace);
    if line.is_empty() {
        return line;
    }
    line + if options.crlf { "\r\n" } else { "\n" }
}

/// The length of `1. `, `2) `, `(a) `, `• ` or `- ` at the start of a line, with its indentation.
fn marker(line: &str) -> usize {
    let body = line.trim_start();
    let indent = line.len() - body.len();
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    let after = &body[digits..];
    let next = |text: &str| text.chars().nth(1);
    let length = if (1..=3).contains(&digits) && after.starts_with('.') && !next(after).is_some_and(|c| c.is_ascii_digit()) {
        // 3.14 is a number, 1.First an entry.
        digits + 1
    } else if (1..=3).contains(&digits) && after.starts_with(')') && next(after).is_none_or(char::is_whitespace) {
        digits + 1
    } else if matches!(body.as_bytes(), [b'(', letter, b')', ..] if letter.is_ascii_alphabetic()) {
        3
    } else {
        match body.chars().next() {
            Some(bullet @ ('•' | '◦' | '▪' | '‣' | '●' | '○')) => bullet.len_utf8(),
            // A dash with something right behind it is a minus or part of a word.
            Some(dash @ ('-' | '–' | '—' | '*')) if next(body).is_none_or(char::is_whitespace) => dash.len_utf8(),
            _ => return 0,
        }
    };
    let rest = &body[length..];
    indent + length + (rest.len() - rest.trim_start().len())
}

pub fn remove_numbering(text: &str) -> String {
    text.split_inclusive('\n')
        .map(|line| {
            let body = line.trim_end_matches(['\r', '\n']);
            &line[marker(body)..]
        })
        .collect()
}

/// The end of the code, tag or web address that starts at `at`, if there is one.
fn protected(text: &str, at: usize) -> Option<usize> {
    let rest = &text[at..];
    let until = |start: usize, end: &str| rest.get(start..)?.find(end).map(|found| at + start + found + end.len());
    if rest.starts_with("```") {
        return until(3, "```");
    }
    if rest.starts_with('`') {
        let line = &rest[1..rest.find('\n').unwrap_or(rest.len()).max(1)];
        return line.find('`').map(|found| at + 1 + found + 1);
    }
    if let Some(tag) = rest.strip_prefix('<') {
        let named = |name: &str| tag.get(..name.len()).is_some_and(|start| start.eq_ignore_ascii_case(name));
        for (name, end) in [("code", "</code>"), ("pre", "</pre>")] {
            if named(name) {
                // Closing tags are nearly always in lower case.
                return until(1, end).or_else(|| until(1, ">"));
            }
        }
        // `a < b` is not a tag.
        return tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!').then(|| until(1, ">")).flatten();
    }
    let web = ["http://", "https://"].into_iter().any(|scheme| rest.starts_with(scheme));
    web.then(|| at + rest.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '”' | '»')).unwrap_or(rest.len()))
}

pub fn unify_quotes(text: &str, options: &Options) -> String {
    let (open_mark, close_mark, apostrophe) = match options.quotes.as_str() {
        "single" => ("'", "'", "'"),
        "smart-double" => ("“", "”", "’"),
        "smart-single" => ("‘", "’", "’"),
        _ => ("\"", "\"", "'"),
    };
    let mut result = String::with_capacity(text.len());
    let (mut open, mut before, mut skip) = (false, ' ', 0);
    for (at, c) in text.char_indices() {
        if at < skip {
            before = c;
            continue;
        }
        if matches!(c, '`' | '<' | 'h') {
            if let Some(end) = protected(text, at) {
                result.push_str(&text[at..end]);
                skip = end;
                before = c;
                continue;
            }
        }
        let after = text[at + c.len_utf8()..].chars().next().unwrap_or(' ');
        let single = matches!(c, '‘' | '’' | '‛' | '‚');
        // 5" is a length.
        let quote = single || matches!(c, '“' | '”' | '„' | '‟' | '‹' | '›' | '«' | '»') || (c == '"' && (open || !before.is_ascii_digit()));
        if !quote {
            result.push(c);
        } else if single && before.is_alphanumeric() && (after.is_alphanumeric() || !open) || (c == '’' && after.is_ascii_digit()) {
            // don’t, dogs’ and ’90s
            result.push_str(apostrophe);
        } else {
            let opens = (before.is_whitespace() || "([{¡¿".contains(before)) && after.is_alphanumeric();
            let closes = (before.is_alphanumeric() || ".!?…)]}".contains(before)) && !after.is_alphanumeric();
            open = opens || (!closes && !open);
            result.push_str(if open { open_mark } else { close_mark });
        }
        before = c;
    }
    result
}

/// For every byte, whether it belongs to one of the abbreviations.
fn abbreviated(text: &str, abbreviations: &[String]) -> Vec<bool> {
    let mut found = vec![false; text.len()];
    let mut before = ' ';
    for (at, c) in text.char_indices() {
        if !before.is_alphanumeric() && c.is_alphanumeric() {
            for short in abbreviations {
                let mut rest = text[at..].char_indices();
                let same = short.chars().all(|wanted| rest.next().is_some_and(|(_, c)| c == wanted || c.to_lowercase().eq([wanted])));
                let end = rest.next().map_or(text.len(), |(offset, _)| at + offset);
                // "Dr" without its point must not hide the start of "Drink".
                let whole = short.ends_with('.') || !text[end..].starts_with(char::is_alphanumeric);
                if same && whole {
                    found[at..end].fill(true);
                }
            }
        }
        before = c;
    }
    found
}

pub fn capitalize_sentences(text: &str, options: &Options) -> String {
    let short = abbreviated(text, &options.abbreviations);
    let mut result = String::with_capacity(text.len());
    // Whether a sentence may start here, and whether one has just ended.
    let (mut start, mut ended) = (true, false);
    for (at, c) in text.char_indices() {
        match c {
            '\n' | '\r' | '\u{2028}' | '\u{2029}' => (start, ended) = (true, false),
            c if c.is_whitespace() => (start, ended) = (start || ended, false),
            '.' | '!' | '?' | '…' if !short[at] => ended = !start || ended,
            '"' | '\'' | '“' | '”' | '‘' | '’' | '«' | '»' | '(' | ')' | '[' | ']' | '¿' | '¡' => {}
            // The mark of a list entry.
            '-' | '–' | '—' | '•' | '*' if start => {}
            c => {
                let word = || text[at..].split(char::is_whitespace).next().unwrap_or_default();
                // Addresses and names such as iPhone keep their first letter.
                let plain = |word: &str| {
                    !word.contains("://") && !word.contains('@') && !word.starts_with("www.") && !word.chars().nth(1).is_some_and(char::is_uppercase)
                };
                if start && c.is_lowercase() && !short[at] && plain(word()) {
                    result.extend(c.to_uppercase());
                    (start, ended) = (false, false);
                    continue;
                }
                (start, ended) = (false, false);
            }
        }
        result.push(c);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(quotes: &str) -> Options {
        let abbreviations = ["e.g.", "dr.", "et al.", "p. ej.", "etc."].map(String::from).to_vec();
        Options { quotes: quotes.into(), space: " ".into(), crlf: false, abbreviations }
    }

    #[test]
    fn spaces_are_normalized() {
        assert_eq!(normalize_whitespace("a \u{a0}\u{2009} б\n  c", &set("")), "a б\n c");
        assert_eq!(normalize_whitespace("a  b", &Options { space: "·".into(), ..set("") }), "a·b");
        assert_eq!(remove_invisible("a\u{200b}\u{7}\r\n\tй\u{a0}е\u{301}👨‍👩‍👧\u{2028}", &set("")), "a\r\n\tй е\u{301}👨‍👩‍👧\n");
        assert_eq!(single_paragraph("  раз\r\nдва\u{200b}\n\n\tтри  \n", &set("")), "раз два три\n");
        assert_eq!(single_paragraph("a\nb", &Options { space: "\u{a0}".into(), crlf: true, ..set("") }), "a\u{a0}b\r\n");
        assert_eq!(single_paragraph(" \n ", &set("")), "");
    }

    #[test]
    fn line_breaks_get_one_format() {
        assert_eq!(line_breaks("a\r\nb\rc\nd", &set("")), "a\nb\nc\nd");
        assert_eq!(line_breaks("a\r\nb\n", &Options { crlf: true, ..set("") }), "a\r\nb\r\n");
    }

    #[test]
    fn list_marks_are_removed() {
        for (line, expected) in [
            ("1. first", "first"),
            ("  12.second", "second"),
            ("3) third", "third"),
            ("(a) раз", "раз"),
            ("• 👋", "👋"),
            ("•dot", "dot"),
            ("- item", "item"),
            ("– item", "item"),
            ("3.14 is pi", "3.14 is pi"),
            ("-5 degrees", "-5 degrees"),
            ("1999. a year", "1999. a year"),
            ("(ab) no", "(ab) no"),
            ("plain", "plain"),
            ("  indented", "  indented"),
            ("", ""),
        ] {
            assert_eq!(remove_numbering(line), expected);
        }
        assert_eq!(remove_numbering("1. a\r\n\r\n2. b\n-\nc"), "a\r\n\r\nb\n\nc");
    }

    #[test]
    fn quotes_are_unified() {
        let text = "«Привет», “it’s” ‘ok’ dogs’ ’90s";
        assert_eq!(unify_quotes(text, &set("double")), "\"Привет\", \"it's\" \"ok\" dogs' '90s");
        assert_eq!(unify_quotes(text, &set("single")), "'Привет', 'it's' 'ok' dogs' '90s");
        assert_eq!(unify_quotes(text, &set("smart-double")), "“Привет”, “it’s” “ok” dogs’ ’90s");
        assert_eq!(unify_quotes("(\"a b.\") 5\" „c“", &set("smart-single")), "(‘a b.’) 5\" ‘c’");
        for same in ["`“a”`", "```\n“a”\n```", "<a title=“x”>", "<code>“a”</code>", "https://example.com/“a", "a < b"] {
            assert_eq!(unify_quotes(same, &set("double")), same);
        }
        assert_eq!(unify_quotes("`я “a” https://я/“", &set("double")), "`я \"a\" https://я/“");
    }

    #[test]
    fn sentences_start_with_a_capital() {
        for (text, expected) in [
            ("hello. world! привет?  «да». 👋 ok", "Hello. World! Привет?  «Да». 👋 ok"),
            ("see example.com. then go", "See example.com. Then go"),
            ("ask dr. smith, e.g. today, et al. etc. now", "Ask dr. smith, e.g. today, et al. etc. now"),
            ("one\n  two\r\n\"three\"", "One\n  Two\r\n\"Three\""),
            ("https://a.b\niPhone\nme@x.y\n3 cats. 5 dogs", "https://a.b\niPhone\nme@x.y\n3 cats. 5 dogs"),
            ("wait... what?! no", "Wait... What?! No"),
            ("- one - two\n• раз\n1. three", "- One - two\n• Раз\n1. Three"),
            ("", ""),
        ] {
            assert_eq!(capitalize_sentences(text, &set("")), expected);
        }
    }
}
