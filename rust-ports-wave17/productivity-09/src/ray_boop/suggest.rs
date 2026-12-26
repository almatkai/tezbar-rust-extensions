//! Guesses from the look of a text which scripts may be wanted.
use super::words::trimmed;
use regex::Regex;

/// Suggestions shown for one text.
const MOST: usize = 10;

enum Look {
    Pattern(&'static str),
    Test(fn(&str) -> bool),
}

struct Rule {
    look: Look,
    /// How sure this makes, in percent.
    sure: u8,
    reason: &'static str,
    scripts: &'static [&'static str],
}

const fn rule(look: Look, sure: u8, reason: &'static str, scripts: &'static [&'static str]) -> Rule {
    Rule { look, sure, reason, scripts }
}

use Look::{Pattern, Test};

const RULES: [Rule; 21] = [
    rule(Pattern(r"^\s*[{\[]"), 90, "JSON", &["formatJSON", "minifyJSON", "jsonToYaml", "jsonToCSV", "jsonToQuery", "sortJSON"]),
    rule(Pattern("^[A-Za-z0-9+/]+=*$"), 80, "Base64", &["base64Decode", "jwtDecode"]),
    rule(Pattern(r"https?://\S+"), 80, "Address", &["urlDecode", "urlEncode", "urlDefang"]),
    rule(Pattern("<[^>]+>"), 80, "HTML or XML", &["htmlDecode", "htmlEncode", "formatXML"]),
    rule(Test(is_table), 80, "Table with commas", &["csvToJson", "csvToJsonHeaderless"]),
    rule(Pattern("#[0-9A-Fa-f]{6}"), 90, "Hexadecimal color", &["hex2rgb", "contrastingColor"]),
    rule(Pattern(r"rgb\(\s*[0-9]+\s*,\s*[0-9]+\s*,\s*[0-9]+\s*\)"), 90, "RGB color", &["rgb2hex", "contrastingColor"]),
    rule(Pattern(r"^\s*[0-9]{1,3}\s*,\s*[0-9]{1,3}\s*,\s*[0-9]{1,3}\s*$"), 80, "Three color values", &["rgb2hex", "contrastingColor"]),
    rule(Pattern("^[01]+$"), 70, "Binary number", &["binaryToDecimal"]),
    rule(Pattern("^[0-9A-Fa-f]+$"), 60, "Hexadecimal number", &["hexToDecimal", "hexToASCII"]),
    rule(Pattern("^(?:[0-9]{10}|[0-9]{13})$"), 80, "Time stamp", &["dateToTimestamp", "dateToUTC"]),
    rule(Pattern(r"(?i-u:\b(?:SELECT|INSERT|UPDATE|DELETE|CREATE|ALTER|DROP)\b)"), 80, "SQL", &["formatSQL", "minifySQL"]),
    rule(Pattern(r"[{;}]\s*[a-zA-Z-]+\s*:\s*[^;]+"), 80, "Style sheet", &["formatCSS", "minifyCSS"]),
    rule(Pattern(r"(?m)^[a-zA-Z_][a-zA-Z0-9_]*:\s*$"), 70, "YAML", &["yamlToJson"]),
    rule(Test(is_upper), 60, "Only capitals", &["downcase", "startCase", "camelCase"]),
    rule(Test(is_lower), 60, "Only small letters", &["upcase", "startCase", "camelCase"]),
    rule(Pattern("[?&][a-zA-Z0-9_]+="), 80, "Query of an address", &["queryToJson", "urlDecode"]),
    rule(Pattern(r"^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]*$"), 90, "JSON Web Token", &["jwtDecode"]),
    rule(Test(has_lines), 40, "Several lines", &["sort", "shuffleLines", "reverseLines", "removeDuplicates"]),
    rule(Pattern(r"\s{2,}"), 50, "Extra white space", &["trim", "collapse"]),
    rule(Pattern("[“”‘’]"), 80, "Curly quotes", &["replaceSmartQuotes"]),
];

fn full_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').filter(|line| !trimmed(line).is_empty())
}

/// Every line has about as many commas as the first.
fn is_table(text: &str) -> bool {
    let cells = |line: &str| line.split(',').count();
    let first = full_lines(text).next().map_or(0, cells);
    first > 1 && full_lines(text).count() > 1 && full_lines(text).all(|line| cells(line).abs_diff(first) <= 1)
}

fn every_word(text: &str, fits: impl Fn(&str) -> bool) -> bool {
    text.split_whitespace().count() > 1 && text.split_whitespace().all(fits)
}

fn is_upper(text: &str) -> bool {
    every_word(text, |word| word.contains(|c: char| c.is_ascii_uppercase()) && word == word.to_uppercase())
}

fn is_lower(text: &str) -> bool {
    every_word(text, |word| word.contains(|c: char| c.is_ascii_lowercase()) && word == word.to_lowercase())
}

fn has_lines(text: &str) -> bool {
    full_lines(text).nth(3).is_some()
}

#[derive(Debug, PartialEq)]
pub struct Suggestion {
    pub key: &'static str,
    pub sure: u8,
    pub reasons: Vec<&'static str>,
}

pub fn suggest(text: &str) -> Vec<Suggestion> {
    let mut found: Vec<Suggestion> = vec![];
    if trimmed(text).is_empty() {
        return found;
    }
    for rule in &RULES {
        let fits = match rule.look {
            Pattern(pattern) => Regex::new(pattern).is_ok_and(|regex| regex.is_match(text)),
            Test(test) => test(text),
        };
        for key in rule.scripts.iter().filter(|_| fits) {
            match found.iter_mut().find(|known| known.key == *key) {
                Some(known) => {
                    known.sure = known.sure.max(rule.sure);
                    known.reasons.push(rule.reason);
                }
                None => found.push(Suggestion { key, sure: rule.sure, reasons: vec![rule.reason] }),
            }
        }
    }
    found.sort_by_key(|suggestion| std::cmp::Reverse(suggestion.sure));
    found.truncate(MOST);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_are_those_of_the_original() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("../../tests/suggestions.json")).unwrap();
        assert!(cases.len() > 20);
        for case in cases {
            let found: Vec<String> = suggest(case["text"].as_str().unwrap()).iter().map(|found| format!("{} {}", found.key, found.sure)).collect();
            assert_eq!(serde_json::json!(found), case["found"], "{}", case["text"]);
        }
    }

    #[test]
    fn curly_quotes_are_seen() {
        let found = suggest("“Да”");
        assert_eq!(found, [Suggestion { key: "replaceSmartQuotes", sure: 80, reasons: vec!["Curly quotes"] }]);
        assert!(suggest(" \n").is_empty());
    }

    #[test]
    fn every_suggested_script_exists() {
        for rule in &RULES {
            assert!(matches!(rule.look, Test(_)) || matches!(rule.look, Pattern(pattern) if Regex::new(pattern).is_ok()), "{}", rule.reason);
            for key in rule.scripts {
                assert!(super::super::scripts::ALL.iter().any(|script| script.key == *key), "{key}");
            }
        }
    }
}
