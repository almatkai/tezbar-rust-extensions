//! Letters, words and lines. JavaScript's `\w` only knows Latin letters, digits and `_`, and so do
//! the scripts here that work with words.
use super::{Output, Script};
use icu_collator::{
    options::{CollatorOptions, Strength},
    preferences::CollationNumericOrdering,
    Collator, CollatorPreferences,
};
use icu_normalizer::{ComposingNormalizerBorrowed as Composing, DecomposingNormalizerBorrowed as Decomposing};
use regex::Regex;
use std::{
    collections::HashSet,
    hash::{BuildHasher, Hasher},
};

/// White space as JavaScript sees it.
pub fn blank(c: char) -> bool {
    c == '\u{feff}' || c != '\u{85}' && c.is_whitespace()
}

/// Replaces every match. All patterns are fixed, so a broken one shows in the tests.
pub fn swap(text: &str, pattern: &str, with: &str) -> String {
    match Regex::new(pattern) {
        Ok(regex) => regex.replace_all(text, with).into_owned(),
        Err(_) => text.to_owned(),
    }
}

pub fn trimmed(text: &str) -> &str {
    text.trim_matches(blank)
}

/// Runs of white space become one blank.
pub fn squeezed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut gap = false;
    for c in text.chars() {
        if !blank(c) {
            out.push(c);
        } else if !gap {
            out.push(' ');
        }
        gap = blank(c);
    }
    out
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn camel(text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for (at, c) in text.char_indices() {
        let word = c.is_ascii_alphanumeric() || c == '_';
        if at == 0 && word {
            out.push(c.to_ascii_lowercase());
        } else if word && !inside {
            out.push(c.to_ascii_uppercase());
        } else if !blank(c) {
            out.push(c);
        }
        inside = word;
    }
    out
}

/// Splits at everything that is no word sign and in front of capitals.
fn parts(text: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    // The kind of the sign before: nothing, a gap or a word.
    let mut before = ' ';
    for (at, c) in text.char_indices() {
        let word = c.is_ascii_alphanumeric() || c == '_';
        if !word && (at == 0 || before == 'w') || c.is_ascii_uppercase() && before == 'w' {
            parts.push(String::new());
        }
        if let Some(part) = parts.last_mut().filter(|_| word) {
            part.push(c);
        }
        before = if word { 'w' } else { '-' };
    }
    parts
}

fn joined(text: &str, with: &str, change: impl Fn(&str) -> String) -> Script {
    let parts: Vec<String> = parts(text).iter().map(|part| change(part)).collect();
    Ok(parts.join(with).into())
}

/// Numbers that nobody has to trust: the seed comes from the hash keys of the standard library.
struct Dice(u64);

impl Dice {
    fn new() -> Self {
        Self(std::collections::hash_map::RandomState::new().build_hasher().finish() | 1)
    }

    /// A number below `limit`.
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        let limit = u64::try_from(limit.max(1)).unwrap_or(u64::MAX);
        usize::try_from((self.0 >> 11) % limit).unwrap_or(0)
    }

    fn shuffle<T>(&mut self, things: &mut [T]) {
        for i in (1..things.len()).rev() {
            things.swap(i, self.below(i + 1));
        }
    }
}

pub fn camel_case(text: &str) -> Script {
    Ok(camel(text).into())
}

pub fn kebab_case(text: &str) -> Script {
    joined(text, "-", str::to_lowercase)
}

pub fn snake_case(text: &str) -> Script {
    joined(text, "_", str::to_lowercase)
}

pub fn start_case(text: &str) -> Script {
    joined(text, " ", |part| capital(&part.to_lowercase()))
}

pub fn sponge_case(text: &str) -> Script {
    let mut dice = Dice::new();
    let mut out = String::new();
    for (at, c) in text.char_indices() {
        match dice.below(2) {
            // The first letter stays as it is.
            _ if at == 0 => out.push(c),
            0 => out.extend(c.to_lowercase()),
            _ => out.extend(c.to_uppercase()),
        }
    }
    Ok(out.into())
}

pub fn upper(text: &str) -> Script {
    Ok(text.to_uppercase().into())
}

pub fn lower(text: &str) -> Script {
    Ok(text.to_lowercase().into())
}

pub fn toggle_camel_hyphen(text: &str) -> Script {
    let rule = |pattern: &str| Regex::new(pattern).map_err(|error| error.to_string());
    let hyphens = rule("[^0-9A-Za-z_]+([^\n\r\u{2028}\u{2029}])")?;
    let rules = [
        (rule("[^a-zA-Z0-9]+")?, "-"),
        (rule("([A-Z]+)([A-Z][a-z])")?, "$1-$2"),
        (rule("([a-z])([A-Z])")?, "$1-$2"),
        (rule("([0-9])([^0-9])")?, "$1-$2"),
        (rule("([^0-9])([0-9])")?, "$1-$2"),
        (rule("-+")?, "-"),
    ];
    let line = |line: &str| {
        if line.contains('-') {
            return hyphens.replace_all(line, |found: &regex::Captures| found[1].to_uppercase()).into_owned();
        }
        rules.iter().fold(line.to_owned(), |out, (rule, with)| rule.replace_all(&out, *with).into_owned()).to_lowercase()
    };
    Ok(text.split('\n').map(line).collect::<Vec<_>>().join("\n").into())
}

pub fn hashtag(text: &str) -> Script {
    if text.is_empty() {
        return Err("There is no text for a hashtag".into());
    }
    let text = swap(text, "\n+", " ");
    let kept = |c: char| c.is_ascii_alphanumeric() || blank(c) || matches!(c, 'À'..='Ö' | 'Ø'..='ö' | 'ø'..='ÿ');
    let text: String = text.chars().map(|c| if kept(c) { c } else { ' ' }).collect();
    Ok(format!("#{}", text.to_lowercase().split(' ').map(capital).collect::<String>()).into())
}

pub fn trim(text: &str) -> Script {
    Ok(trimmed(text).into())
}

pub fn trim_start(text: &str) -> Script {
    Ok(text.trim_start_matches(blank).into())
}

pub fn trim_end(text: &str) -> Script {
    Ok(text.trim_end_matches(blank).into())
}

pub fn collapse(text: &str) -> Script {
    Ok(trimmed(&squeezed(text)).into())
}

pub fn remove_accents(text: &str) -> Script {
    let plain: String = Decomposing::new_nfd().normalize(text).chars().filter(|c| !matches!(c, '\u{300}'..='\u{36f}')).collect();
    Ok(plain.into())
}

pub fn plain_quotes(text: &str) -> Script {
    Ok(text.replace(['‘', '’'], "'").replace(['“', '”'], "\"").into())
}

pub fn add_slashes(text: &str) -> Script {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '"' | '\'' | '\0') {
            out.push('\\');
        }
        out.push(if c == '\0' { '0' } else { c });
    }
    Ok(out.into())
}

pub fn remove_slashes(text: &str) -> Script {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        out.extend(match c {
            '\\' => chars.next().map(|c| if c == '0' { '\0' } else { c }),
            c => Some(c),
        });
    }
    Ok(out.into())
}

pub fn nfc(text: &str) -> Script {
    Ok(Composing::new_nfc().normalize(text).into_owned().into())
}

pub fn nfd(text: &str) -> Script {
    Ok(Decomposing::new_nfd().normalize(text).into_owned().into())
}

pub fn nfkc(text: &str) -> Script {
    Ok(Composing::new_nfkc().normalize(text).into_owned().into())
}

pub fn nfkd(text: &str) -> Script {
    Ok(Decomposing::new_nfkd().normalize(text).into_owned().into())
}

/// Marks that belong to the letter in front of them stay behind it.
pub fn reverse(text: &str) -> Script {
    let mark = |c: char| matches!(c, '\u{300}'..='\u{36f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}');
    let mut letters: Vec<String> = vec![];
    for c in text.chars() {
        match letters.last_mut().filter(|letter| mark(c) && !letter.starts_with(mark)) {
            Some(letter) => letter.push(c),
            None => letters.push(c.into()),
        }
    }
    Ok(letters.into_iter().rev().collect::<String>().into())
}

pub fn shuffle_characters(text: &str) -> Script {
    let mut chars: Vec<char> = text.chars().collect();
    Dice::new().shuffle(&mut chars);
    Ok(chars.into_iter().collect::<String>().into())
}

pub fn join(text: &str) -> Script {
    Ok(text.replace('\n', "").into())
}

pub fn join_with_comma(text: &str) -> Script {
    Ok(text.replace('\n', ",").into())
}

pub fn join_with_space(text: &str) -> Script {
    Ok(text.replace('\n', " ").into())
}

fn backwards(text: &str) -> String {
    text.split('\n').rev().collect::<Vec<_>>().join("\n")
}

pub fn reverse_lines(text: &str) -> Script {
    Ok(backwards(text).into())
}

pub fn shuffle_lines(text: &str) -> Script {
    let mut lines: Vec<&str> = text.split('\n').collect();
    Dice::new().shuffle(&mut lines);
    Ok(lines.join("\n").into())
}

/// Sorts by the rules of Unicode. Lines that are sorted already come out the other way round.
fn sorted(text: &str, natural: bool) -> Script {
    let mut preferences = CollatorPreferences::default();
    let mut options = CollatorOptions::default();
    if natural {
        preferences.numeric_ordering = Some(CollationNumericOrdering::True);
        options.strength = Some(Strength::Primary);
    }
    let collator = Collator::try_new(preferences, options).map_err(|_| "The sorting rules could not be loaded")?;
    let mut lines: Vec<&str> = text.strip_suffix('\n').unwrap_or(text).split('\n').collect();
    lines.sort_by(|a, b| collator.compare(a, b));
    let sorted = lines.join("\n");
    Ok(if sorted == text { backwards(&sorted) } else { sorted }.into())
}

pub fn sort(text: &str) -> Script {
    sorted(text, false)
}

pub fn natural_sort(text: &str) -> Script {
    sorted(text, true)
}

/// Compares names for the list of scripts.
pub fn by_name(a: &str, b: &str) -> std::cmp::Ordering {
    match Collator::try_new(CollatorPreferences::default(), CollatorOptions::default()) {
        Ok(collator) => collator.compare(a, b),
        Err(_) => a.cmp(b),
    }
}

pub fn unique_lines(text: &str) -> Script {
    let mut seen = HashSet::new();
    let lines: Vec<&str> = text.split('\n').collect();
    let kept: Vec<&str> = lines.iter().copied().filter(|line| seen.insert(*line)).collect();
    let info = format!("{} lines removed", lines.len() - kept.len());
    Ok(Output { text: Some(kept.join("\n")), info })
}

pub fn compare_lines(text: &str) -> Script {
    let mut lines = text.split('\n');
    let first = lines.next();
    let different: Vec<String> = lines.enumerate().filter(|(_, line)| Some(*line) != first).map(|(at, _)| (at + 2).to_string()).collect();
    match different.as_slice() {
        [] => Ok(Output::info("Lines are equal".into())),
        [one] => Err(format!("Line {one} is not equal to line 1")),
        more => Err(format!("Lines {} are not equal to line 1", more.join(", "))),
    }
}

pub fn count_characters(text: &str) -> Script {
    Ok(Output::info(format!("{} characters", text.encode_utf16().count())))
}

pub fn count_words(text: &str) -> Script {
    Ok(Output::info(format!("{} words", text.split(blank).filter(|word| !word.is_empty()).count())))
}

pub fn count_lines(text: &str) -> Script {
    Ok(Output::info(format!("{} lines", text.split('\n').count())))
}

pub fn size(text: &str) -> Script {
    let bytes = text.len();
    // Sizes are far below the limits of a float.
    let shown = |unit: f64, name: &str| format!("{:.2} {name}", bytes as f64 / unit);
    Ok(Output::info(match bytes {
        0..=100_000 => format!("{bytes} bytes"),
        100_001..=1_000_000 => shown(1e3, "KB"),
        _ => shown(1e6, "MB"),
    }))
}

pub fn quote(text: &str) -> Script {
    Ok(text.split('\n').map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n").into())
}

/// Leaves out the first 30 percent of the words.
pub fn wadsworth(text: &str) -> Script {
    let words: Vec<&str> = text.split(' ').collect();
    let skipped = (words.len() * 3).div_ceil(10);
    Ok(words[skipped.min(words.len())..].join(" ").into())
}

/// The placeholder text everybody knows, after Cicero.
const LOREM: &str = "lorem ipsum dolor sit amet consectetur adipisicing elit sed do eiusmod tempor incididunt ut labore et dolore magna aliqua
enim ad minim veniam quis nostrud exercitation ullamco laboris nisi aliquip ex ea commodo consequat duis aute irure in reprehenderit voluptate velit
esse cillum eu fugiat nulla pariatur excepteur sint occaecat cupidatat non proident sunt culpa qui officia deserunt mollit anim id est laborum";

pub fn lorem(_text: &str) -> Script {
    let words: Vec<&str> = LOREM.split_whitespace().collect();
    let mut dice = Dice::new();
    let sentence: Vec<&str> = (0..100).map(|_| words[dice.below(words.len())]).collect();
    Ok(format!("{}.", capital(&sentence.join(" "))).into())
}
