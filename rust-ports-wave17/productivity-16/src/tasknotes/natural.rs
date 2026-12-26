//! Takes one typed line apart: title, notes, tags, contexts, projects, priority and days.
use crate::dates;
use chrono::{NaiveDate, NaiveDateTime};
use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub title: String,
    pub details: String,
    pub priority: String,
    pub due: Option<NaiveDate>,
    pub scheduled: Option<NaiveDate>,
    pub contexts: Vec<String>,
    pub projects: Vec<String>,
    pub tags: Vec<String>,
}

struct Patterns {
    details: Regex,
    tag: Regex,
    context: Regex,
    project: [Regex; 2],
    project_end: Regex,
    priority: [Regex; 3],
    prefix: Regex,
    lead: Regex,
    tail: Regex,
}

const LEVELS: &str = "p[0-4]|urgent|highest|high|medium|normal|low|lowest";

fn patterns() -> Option<&'static Patterns> {
    static ALL: OnceLock<Option<Patterns>> = OnceLock::new();
    ALL.get_or_init(|| {
        let new = |pattern: &str| Regex::new(&format!("(?i){pattern}")).ok();
        Some(Patterns {
            details: new(r"\s(?:--|//)\s(.+)$")?,
            tag: new(r"(^|\s)#([\p{L}\p{N}_/-]+)")?,
            context: new(r"(^|\s)@([\p{L}\p{N}_/-]+)")?,
            project: [new(r"(?:^|\s)(?:projects?|proj)[:=]\s*")?, new(r"(?:^|\s)(?:in|for)\s+projects?\s+")?],
            project_end: new(&format!(r"\s+(?:due|by|before|do|start|scheduled?|on|at|today|tomorrow|tonight|next|this|priority|{LEVELS})\b|\s[#@!]|\s(?:--|//)\s"))?,
            priority: [
                new(&format!(r"\b(?:priority[:\s-]*)?({LEVELS})\s+priority\b"))?,
                new(&format!(r"\bpriority[:\s-]*({LEVELS})\b"))?,
                new(&format!(r"(?:^|\s)!({LEVELS})\b"))?,
            ],
            prefix: new(r"\b(due|by|before|do|start|scheduled?|on|at)\s+$")?,
            lead: new(r"^(?:add|create|capture|remind me to|remember to|todo|task)\b[:\s-]*")?,
            tail: new(r"\s+[,;:]$")?,
        })
    })
    .as_ref()
}

fn squeezed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn add(list: &mut Vec<String>, value: &str) {
    let value = value.trim();
    if !value.is_empty() && !list.iter().any(|known| known == value) {
        list.push(value.to_owned());
    }
}

/// Takes the words out of the text that begin with a sign.
fn signed(text: &str, pattern: &Regex) -> (String, Vec<String>) {
    let mut values = vec![];
    let rest = pattern.replace_all(text, |found: &regex::Captures| {
        add(&mut values, found.get(2).map_or("", |value| value.as_str()));
        " "
    });
    (squeezed(&rest), values)
}

/// A project goes on until a day, a priority or another sign begins.
fn projects(text: &str, patterns: &Patterns) -> (String, Vec<String>) {
    let (mut text, mut values) = (text.to_owned(), vec![]);
    for start in &patterns.project {
        // Every round takes a piece away, so this ends.
        while let Some(found) = start.find(&text) {
            let rest = &text[found.end()..];
            let first = rest.chars().next().map_or(0, char::len_utf8);
            let end = patterns.project_end.find_at(rest, first).map_or(rest.len(), |end| end.start());
            for value in rest[..end].split(',') {
                let value = value.trim();
                add(&mut values, value.strip_suffix(['.', ';', ':']).unwrap_or(value));
            }
            text = squeezed(&format!("{} {}", &text[..found.start()], &rest[end..]));
        }
    }
    (text, values)
}

fn level(word: &str) -> &'static str {
    match word.to_lowercase().as_str() {
        "p0" | "urgent" | "highest" => "highest",
        "p1" | "high" => "high",
        "p3" | "low" => "low",
        "p4" | "lowest" => "lowest",
        _ => "medium",
    }
}

/// `scheduled_first` says what a day means without a word such as "by" or "on" in front of it.
pub fn parse(input: &str, now: NaiveDateTime, scheduled_first: bool) -> Parsed {
    let input = input.trim();
    let mut out = Parsed::default();
    // The patterns are fixed and a test compiles them all.
    let Some(patterns) = patterns() else { return Parsed { title: input.to_owned(), ..out } };
    let mut text = input.to_owned();
    if let Some((place, details)) = patterns.details.captures(input).and_then(|found| Some((found.get(0)?, found.get(1)?))) {
        out.details = details.as_str().trim().to_owned();
        text = input[..place.start()].trim().to_owned();
    }
    (text, out.tags) = signed(&text, &patterns.tag);
    (text, out.contexts) = signed(&text, &patterns.context);
    (text, out.projects) = projects(&text, patterns);
    for pattern in &patterns.priority {
        if let Some(found) = pattern.captures_iter(&text).last().and_then(|found| found.get(1)) {
            out.priority = level(found.as_str()).to_owned();
        }
        text = squeezed(&pattern.replace_all(&text, " "));
    }
    let days = dates::find(&text, now);
    let mut rest = text.clone();
    for found in days.iter().rev() {
        let word = patterns.prefix.captures(&text[..found.start]);
        let kind = word.as_ref().and_then(|word| word.get(1)).map(|word| word.as_str().to_lowercase());
        let scheduled = kind.map_or(scheduled_first, |word| !matches!(word.as_str(), "due" | "by" | "before"));
        // From behind, so the first day of each kind is the one that stays.
        *(if scheduled { &mut out.scheduled } else { &mut out.due }) = Some(found.day);
        let start = word.and_then(|word| word.get(0)).map_or(found.start, |word| word.start());
        rest.replace_range(start..found.end, " ");
    }
    let title = squeezed(&rest);
    let title = patterns.lead.replace(&title, "");
    let title = squeezed(&patterns.tail.replace(&title, ""));
    out.title = if title.is_empty() { input.to_owned() } else { title };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(input: &str) -> Parsed {
        parse(input, NaiveDateTime::parse_from_str("2026-03-04 12:30", "%Y-%m-%d %H:%M").unwrap(), true)
    }

    fn day(text: &str) -> Option<NaiveDate> {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
    }

    fn list(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn the_examples_of_the_original() {
        assert_eq!(
            read("Follow up with Alex tomorrow morning #work @calls high priority"),
            Parsed { title: "Follow up with Alex".into(), priority: "high".into(), scheduled: day("2026-03-05"), contexts: list(&["calls"]), tags: list(&["work"]), ..Parsed::default() }
        );
        assert_eq!(
            read("Submit expenses by Friday #admin @office !p2"),
            Parsed { title: "Submit expenses".into(), priority: "medium".into(), due: day("2026-03-06"), contexts: list(&["office"]), tags: list(&["admin"]), ..Parsed::default() }
        );
        assert_eq!(
            read("Prepare launch checklist for project Client Launch tomorrow"),
            Parsed { title: "Prepare launch checklist".into(), scheduled: day("2026-03-05"), projects: list(&["Client Launch"]), ..Parsed::default() }
        );
        assert_eq!(
            read("Plan review on May 4 -- Bring project notes"),
            Parsed { title: "Plan review".into(), details: "Bring project notes".into(), scheduled: day("2026-05-04"), ..Parsed::default() }
        );
    }

    #[test]
    fn days_go_where_the_word_before_them_says() {
        let both = read("remind me to pay rent start monday due 2026-03-20");
        assert_eq!((both.title.as_str(), both.scheduled, both.due), ("pay rent", day("2026-03-09"), day("2026-03-20")));
        let plain = parse("call tomorrow", NaiveDateTime::parse_from_str("2026-03-04 12:30", "%Y-%m-%d %H:%M").unwrap(), false);
        assert_eq!((plain.scheduled, plain.due), (None, day("2026-03-05")));
    }

    #[test]
    fn projects_and_other_alphabets() {
        let task = read("Позвонить маме завтра 🙂 #семья/мама @дом proj: Дом, Сад. priority: low");
        assert_eq!((task.title.as_str(), task.projects, task.tags, task.contexts, task.priority.as_str()), ("Позвонить маме завтра 🙂", list(&["Дом", "Сад"]), list(&["семья/мама"]), list(&["дом"]), "low"));
        assert_eq!(read("a project:x project=y").projects, ["x project=y"]);
        assert_eq!(read("project: ").projects, Vec::<String>::new());
    }

    #[test]
    fn a_line_without_a_title_stays_as_it_is() {
        for input in ["tomorrow", "#tag", "task", "🙂", "x"] {
            assert_eq!(read(input).title, input);
        }
        assert_eq!(read("Call mom :").title, "Call mom");
        assert_eq!(read(&"слово ".repeat(3000)).title.chars().count(), 17_999);
    }
}
