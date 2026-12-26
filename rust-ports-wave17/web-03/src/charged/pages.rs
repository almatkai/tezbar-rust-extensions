//! Reads what others publish: the Cairo Book, the list of projects and the newest blocks.
use super::{literal::Literal, numbers as n};
use crate::kit::{self, text};
use num_bigint::BigUint;
use serde_json::{json, Value};
use std::collections::HashMap;

/// The chapters named in the summary of the book, as `[title, file]`.
pub fn chapters(summary: &str) -> Vec<Value> {
    let mut found: Vec<Value> = vec![];
    for line in summary.lines() {
        let mut rest = line;
        while let Some((before, after)) = rest.split_once("](") {
            let title = before.rsplit_once('[').map_or("", |(_, title)| title).replace('`', "");
            let (file, next) = after.split_once(')').unwrap_or((after, ""));
            let safe = file.ends_with(".md") && !file.contains("..") && file.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b)) && !file.starts_with('/');
            if safe && !title.trim().is_empty() && !found.iter().any(|chapter| chapter[1] == file) {
                found.push(json!([title.trim(), file]));
            }
            rest = next;
        }
    }
    found.truncate(1000);
    found
}

/// The next `{{#include …}}` of a page: what is before it, what it says and what is after it.
fn include(page: &str) -> Option<(&str, &str, &str)> {
    let (before, rest) = page.split_once("{{#")?;
    let (inside, after) = rest.split_once("}}")?;
    Some((before, inside, after))
}

/// The file and the part of it that an include names.
fn target(inside: &str) -> Option<(&str, &str)> {
    let (kind, target) = inside.split_once(char::is_whitespace)?;
    ["include", "rustdoc_include", "playground"].contains(&kind).then(|| target.trim().split_once(':').unwrap_or((target.trim(), "")))
}

/// The files with the code of a chapter.
pub fn listings(page: &str) -> Vec<String> {
    let (mut files, mut rest): (Vec<String>, _) = (vec![], page);
    while let Some((_, inside, after)) = include(rest) {
        if let Some((file, _)) = target(inside).filter(|(file, _)| !files.iter().any(|known| known == file)) {
            files.push(file.into());
        }
        rest = after;
    }
    files.truncate(60);
    files
}

/// `2:6` are lines, a word is an anchor in comments of the file, and nothing is the whole file.
fn select(file: &str, part: &str) -> String {
    let marked = |line: &str, mark: &str| line.split_once(mark).map(|(_, name)| name.trim().to_owned());
    let (from, to) = part.split_once(':').unwrap_or((part, part));
    let line = |raw: &str, empty: usize| if raw.is_empty() { Some(empty) } else { raw.parse().ok() };
    let mut inside = false;
    let lines = file.lines().enumerate().filter(|(index, text)| match (line(from, 1), line(to, usize::MAX)) {
        (Some(from), Some(to)) => (from..=to).contains(&(index + 1)),
        _ => {
            if marked(text, "ANCHOR:").is_some_and(|name| name == from) {
                inside = true;
            } else if marked(text, "ANCHOR_END:").is_some_and(|name| name == from) {
                inside = false;
            }
            inside
        }
    });
    let lines: Vec<&str> = lines.map(|(_, text)| text).filter(|text| !text.contains("ANCHOR:") && !text.contains("ANCHOR_END:")).collect();
    lines.join("\n")
}

/// The chapter with its code, and without the HTML around captions.
pub fn chapter(page: &str, files: &HashMap<String, String>) -> String {
    let (mut whole, mut rest) = (String::new(), page);
    while let Some((before, inside, after)) = include(rest) {
        whole.push_str(before);
        if let Some((file, part)) = target(inside) {
            whole.push_str(&files.get(file).map_or_else(|| "// This code could not be loaded. Open the chapter in the browser to see it.".into(), |file| select(file, part)));
        }
        rest = after;
    }
    whole.push_str(rest);
    let mut fenced = false;
    let mut out = String::new();
    for line in whole.lines() {
        fenced ^= line.trim_start().starts_with("```");
        if !fenced && line.trim_start().starts_with('<') {
            out.push_str(&untagged(line));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

fn untagged(line: &str) -> String {
    let mut inside = false;
    let mut keep = |c: &char| {
        inside |= *c == '<';
        let kept = !inside;
        inside &= *c != '>';
        kept
    };
    line.chars().filter(|c| keep(c)).collect()
}

/// The projects in the source code of the ecosystem website. It is read as data and never run.
pub fn projects(source: &str) -> Option<Vec<Value>> {
    let (_, list) = source.split_once("export const allProjects")?;
    let (_, list) = list.split_once('=')?;
    let list = Literal::start(list).ok()?;
    let project = |project: &Literal| {
        let word = |value: Option<&Literal>| value.map_or("", Literal::text).trim().to_owned();
        let on = |name| project.get(name) == Some(&Literal::Bool(true));
        let site = |name| word(project.get("network").and_then(|network| network.get(name)));
        let tags: Vec<&str> = project.get("tags").and_then(Literal::list).unwrap_or_default().iter().map(Literal::text).filter(|tag| !tag.is_empty()).collect();
        let name = word(project.get("name"));
        (!name.is_empty() && !on("isHidden")).then(|| {
            json!({
                "id": word(project.get("id")), "name": name, "description": word(project.get("description")), "tags": tags, "image": word(project.get("image")),
                "main": on("isLive"), "test": on("isTestnetLive"), "website": site("website"), "twitter": site("twitter"), "telegram": site("telegram"), "discord": site("discord"),
            })
        })
    };
    Some(list.list()?.iter().filter_map(project).collect())
}

/// 1234567 as 1,234,567.
pub fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// An amount in fri as STRK, cut to six digits.
fn strk(fri: &BigUint) -> String {
    let millionths = (fri / BigUint::from(10u32).pow(12)).to_string();
    let digits = format!("{millionths:0>7}");
    let (whole, fraction) = digits.split_at(digits.len() - 6);
    format!("{whole}.{fraction} STRK")
}

/// Numbers about the newest blocks, as titles and values.
pub fn stats(blocks: &[Value]) -> Option<Vec<(&'static str, String)>> {
    let newest = blocks.iter().max_by_key(|block| block["block_number"].as_u64())?;
    let oldest = blocks.iter().min_by_key(|block| block["block_number"].as_u64())?;
    let number = newest["block_number"].as_u64()?;
    let mut rows = vec![];
    // The transactions of the oldest block were collected before its time.
    let count: usize = blocks.iter().filter(|block| block["block_number"] != oldest["block_number"]).map(|block| kit::array(&block["transactions"]).len()).sum();
    let seconds = newest["timestamp"].as_u64()?.checked_sub(oldest["timestamp"].as_u64()?)?;
    if let Some(hundredths) = u64::try_from(count).ok().and_then(|count| count.checked_mul(100)?.checked_div(seconds)) {
        rows.push(("Transactions per Second", format!("{}.{:02}", hundredths / 100, hundredths % 100)));
    }
    let fees = blocks.iter().flat_map(|block| kit::array(&block["transactions"])).map(|transaction| &transaction["receipt"]["actual_fee"]);
    let fees: Vec<BigUint> = fees.filter(|fee| fee["unit"] == "FRI").filter_map(|fee| n::parse(text(fee, "amount"))).collect();
    if !fees.is_empty() {
        rows.push(("Average Transaction Fee", strk(&(fees.iter().sum::<BigUint>() / fees.len()))));
    }
    rows.push(("Total Blocks", grouped(number.checked_add(1)?)));
    Some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_names_the_chapters() {
        let summary = "# Book\n[Title](title-page.md) [Foreword](ch00-01.md)\n- [A `if let` B](ch01.md)\n  - [Out](../x.md) [Web](https://a.example/x.md) [Same](ch01.md)\n- [Open](";
        assert_eq!(chapters(summary), [json!(["Title", "title-page.md"]), json!(["Foreword", "ch00-01.md"]), json!(["A if let B", "ch01.md"])]);
    }

    #[test]
    fn code_comes_from_its_files() {
        let page = "# T\n```cairo\n{{#include ../l/a.cairo:2:3}}\n```\n{{#rustdoc_include ../l/a.cairo:part}} {{#include ../l/b.cairo}} {{#quiz x}}\n<div align=\"center\"><span>Fig 1</span></div>\n";
        assert_eq!(listings(page), ["../l/a.cairo", "../l/b.cairo"]);
        let files = HashMap::from([("../l/a.cairo".to_owned(), "one\n<two>\nthree\n// ANCHOR: part\nfour\n// ANCHOR_END: part\nfive".to_owned())]);
        let text = chapter(page, &files);
        assert!(text.starts_with("# T\n```cairo\n<two>\nthree\n```\nfour // This code could not be loaded."), "{text}");
        assert!(text.ends_with("\nFig 1\n") && !text.contains("quiz"), "{text}");
        assert_eq!([select("a\nb\nc", "2"), select("a\nb\nc", ":2"), select("a\nb\nc", "2:"), select("a\nb", "nothing")], ["b", "a\nb", "b\nc", ""]);
        assert_eq!(chapter("{{#include", &files), "{{#include\n");
    }

    #[test]
    fn projects_are_data() {
        let source = r#"import type { X } from "x";
            export const allProjects: Array<Project> = [
              { id: "1", name: "A", description: "Text", tags: ["defi", 5], image: "a.png", network: { website: "https://a.example" }, isLive: true, isTestnetLive: false },
              { id: "2", name: "B", network: {}, isHidden: true }, { id: "3" }, "x",
            ];
            export const more = run();"#;
        let found = projects(source).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((&found[0]["name"], &found[0]["tags"], &found[0]["main"], &found[0]["website"]), (&json!("A"), &json!(["defi"]), &json!(true), &json!("https://a.example")));
        assert_eq!(projects("export const allProjects = [run()]"), None);
        assert_eq!(projects("<html>"), None);
    }

    #[test]
    fn numbers_about_blocks() {
        let block = |number: u64, time: u64, fees: &[&str]| {
            let transactions: Vec<Value> = fees.iter().map(|fee| json!({"receipt": {"actual_fee": {"amount": fee, "unit": "FRI"}}})).collect();
            json!({"block_number": number, "timestamp": time, "transactions": transactions})
        };
        let blocks = [block(1_234_566, 110, &["0xde0b6b3a7640000", "0x0"]), block(1_234_564, 100, &["0x0"]), block(1_234_565, 104, &["0x0", "0x0"])];
        assert_eq!(stats(&blocks).unwrap(), [("Transactions per Second", "0.40".into()), ("Average Transaction Fee", "0.200000 STRK".into()), ("Total Blocks", "1,234,567".into())]);
        // Blocks of the same second have no speed.
        assert_eq!(stats(&[block(0, 1, &[])]).unwrap(), [("Total Blocks", "1".into())]);
        assert_eq!(stats(&[]), None);
        assert_eq!(stats(&[json!({"timestamp": "x"})]), None);
        assert_eq!([grouped(0), grouped(999), grouped(1000)], ["0", "999", "1,000"]);
    }
}
