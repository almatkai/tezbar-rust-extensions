//! Joins wrapped lines to paragraphs.
use super::lines::{self, Kind, Line};
use regex::Regex;
use std::sync::LazyLock;

const SOFT_HYPHEN: char = '\u{ad}';

/// The end of a word that goes on in the next line: "well-", "inter\u{ad}", "5-".
static OPEN_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{Nd}][-\u{ad}]$").expect("a fixed pattern"));
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\p{L}\p{Nd}]").expect("a fixed pattern"));

pub struct Options {
    /// Drop a soft hyphen where two lines are joined.
    pub hyphenation: bool,
    pub keep_blank_lines: bool,
    /// Indent list items by two spaces per level.
    pub flatten_bullets: bool,
}

/// Whether the text so far ends inside a code span or the address of a link, where a hyphen is no
/// hyphenation. It is carried on from line to line.
#[derive(Default)]
struct Inside {
    /// The number of backticks that closes the open code span.
    code: usize,
    /// One more than the number of open brackets within the address of a link.
    address: usize,
}

impl Inside {
    fn read(&mut self, line: &str) {
        let bytes = line.as_bytes();
        let mut at = 0;
        while let Some(byte) = bytes.get(at) {
            let next = bytes.get(at + 1);
            at += 1;
            match byte {
                b'\\' if self.code == 0 && next.is_some() => at += 1,
                b'(' if self.address > 0 => self.address += 1,
                b')' if self.address > 0 => self.address -= 1,
                _ if self.address > 0 => {}
                b'`' => {
                    let run = 1 + bytes[at..].iter().take_while(|b| **b == b'`').count();
                    at += run - 1;
                    if self.code == 0 {
                        self.code = run;
                    } else if self.code == run {
                        self.code = 0;
                    }
                }
                b']' if self.code == 0 && next == Some(&b'(') => {
                    self.address = 1;
                    at += 1;
                }
                _ => {}
            }
        }
    }

    fn data(&self) -> bool {
        self.code > 0 || self.address > 0
    }
}

struct Paragraph<'a> {
    first: Line<'a>,
    text: String,
    inside: Inside,
    ended: bool,
}

impl<'a> Paragraph<'a> {
    fn new(first: Line<'a>) -> Self {
        let mut inside = Inside::default();
        inside.read(first.body);
        Self { text: first.body.to_owned(), inside, ended: first.hard.is_some(), first }
    }

    fn takes(&self, line: &Line) -> bool {
        !self.ended && line.kind == Kind::Prose && line.beside(&self.first)
    }

    fn add(&mut self, line: &Line, hyphenation: bool) {
        let next = line.body.trim_start_matches(lines::is_space);
        let tail = self.text.char_indices().rev().nth(1).map_or(0, |(at, _)| at);
        if !self.inside.data() && OPEN_WORD.is_match(&self.text[tail..]) && WORD.is_match(next) {
            // A plain hyphen may belong to the word, so only the soft one goes.
            if hyphenation && self.text.ends_with(SOFT_HYPHEN) {
                self.text.pop();
            }
        } else {
            self.text.push(' ');
        }
        self.text += next;
        self.inside.read(next);
        self.ended = line.hard.is_some();
    }
}

enum Part<'a> {
    Blank,
    Kept(String),
    Paragraph(Paragraph<'a>),
}

pub fn unwrap(text: &str, options: &Options) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut parts: Vec<Part> = vec![];
    for line in lines::read(&text, options.flatten_bullets) {
        match parts.last_mut() {
            Some(Part::Paragraph(open)) if open.takes(&line) => open.add(&line, options.hyphenation),
            _ => parts.push(match line.kind {
                Kind::Blank => Part::Blank,
                Kind::Kept => Part::Kept(format!("{}{}", line.prefix, line.body)),
                Kind::Prose | Kind::Item => Part::Paragraph(Paragraph::new(line)),
            }),
        }
    }
    let mut out: Vec<String> = vec![];
    let is_item = |part: &Part| matches!(part, Part::Paragraph(p) if p.first.kind == Kind::Item);
    // Neighbouring list items are one list; its different indents, from small to large, are the levels.
    for block in parts.chunk_by(|a, b| is_item(a) && is_item(b)) {
        let mut indents: Vec<usize> = block
            .iter()
            .filter_map(|part| match part {
                Part::Paragraph(paragraph) => Some(super::units(paragraph.first.marker.indent)),
                _ => None,
            })
            .collect();
        indents.sort_unstable();
        indents.dedup();
        for part in block {
            match part {
                Part::Blank if !options.keep_blank_lines && out.last().is_some_and(String::is_empty) => {}
                Part::Blank => out.push(String::new()),
                Part::Kept(line) => out.push(line.clone()),
                Part::Paragraph(paragraph) => {
                    let mut first = paragraph.first.clone();
                    let flat = "  ".repeat(indents.binary_search(&super::units(first.marker.indent)).unwrap_or(0));
                    if options.flatten_bullets && first.kind == Kind::Item {
                        first.marker.indent = &flat;
                    }
                    let lead = first.lead();
                    out.push(lead + &paragraph.text);
                }
            }
        }
    }
    while !options.keep_blank_lines && out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_and_addresses_are_followed_over_lines() {
        let data = |line: &str| {
            let mut inside = Inside::default();
            inside.read(line);
            inside.data()
        };
        for (line, open) in [("a `b", true), ("a `b`", false), ("``a`b", true), ("``a`b``", false), (r"\`a", false), ("[a](b(c)", true), ("[a](b(c))", false), (r"[a\](b", false), ("a\\", false), ("`]( é", true)] {
            assert_eq!(data(line), open, "{line}");
        }
    }
}
