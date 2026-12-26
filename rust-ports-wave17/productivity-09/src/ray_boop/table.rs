//! Reads tables of text the way the original's CSV library does: it finds out the separator and
//! the line ends by itself and forgives misplaced quotes.
use super::{
    json::{compact, number, parse, pretty, Entries, Val},
    words::{blank, trimmed},
    Script,
};
use std::collections::{HashMap, HashSet};

const SEPARATORS: [char; 6] = [',', '\t', '|', ';', '\u{1e}', '\u{1f}'];
/// Rows looked at to find out the separator.
const SAMPLE: usize = 10;

/// The line ends of a text, judged by what stands outside of quotes.
fn line_end(text: &str) -> &'static str {
    let parts: Vec<&str> = text.split('"').collect();
    // Every second part stands in quotes, except a last one that never ends.
    let outside: String = parts.iter().enumerate().filter(|(at, _)| at % 2 == 0 || at + 1 == parts.len()).map(|(_, part)| *part).collect();
    let returns: Vec<&str> = outside.split('\r').collect();
    let first_line = outside.split('\n').next().unwrap_or_default();
    if returns.len() == 1 || first_line.len() < outside.len() && first_line.len() < returns[0].len() {
        return "\n";
    }
    let both = returns.iter().filter(|part| part.starts_with('\n')).count();
    if both * 2 >= returns.len() { "\r\n" } else { "\r" }
}

struct Cursor<'a> {
    text: &'a str,
    at: usize,
    /// The next separator and the next line end from `at` on.
    cell: Option<usize>,
    line: Option<usize>,
}

impl Cursor<'_> {
    fn forward(&mut self, at: usize, separator: char, end: &str) {
        self.at = at;
        self.look(at, separator, end);
    }

    /// Searches again only when the place known so far lies behind.
    fn look(&mut self, from: usize, separator: char, end: &str) {
        if self.cell.is_some_and(|cell| cell < from) {
            self.cell = self.text[from..].find(separator).map(|at| from + at);
        }
        if self.line.is_some_and(|line| line < from) {
            self.line = self.text[from..].find(end).map(|at| from + at);
        }
    }

    /// The nearer of the two, and whether it is a line end.
    fn next(&self) -> Option<(usize, bool)> {
        match (self.cell, self.line) {
            (Some(cell), Some(line)) if line < cell => Some((line, true)),
            (Some(cell), _) => Some((cell, false)),
            (None, line) => line.map(|line| (line, true)),
        }
    }
}

fn rows(text: &str, separator: char, end: &str, most: usize) -> Vec<Vec<String>> {
    if text.is_empty() {
        return vec![];
    }
    let mut cursor = Cursor { text, at: 0, cell: text.find(separator), line: text.find(end) };
    let (mut rows, mut row) = (vec![], vec![]);
    while rows.len() < most {
        let start = cursor.at;
        let (cell, stop) = if text[start..].starts_with('"') {
            let mut from = start + 1;
            loop {
                let Some(quote) = text[from..].find('"').map(|at| from + at) else {
                    // The quote never ends.
                    break (text[start + 1..].to_owned(), None);
                };
                from = quote + 1;
                if text[from..].starts_with('"') {
                    from += 1;
                    continue;
                }
                let cell = || text[start + 1..quote].replace("\"\"", "\"");
                if from == text.len() {
                    break (cell(), None);
                }
                cursor.look(from, separator, end);
                // Only white space may stand between the quote and the end of the cell.
                if let Some(next) = cursor.next().filter(|(at, _)| text[from..*at].chars().all(blank)) {
                    break (cell(), Some(next));
                }
            }
        } else {
            let next = cursor.next();
            (text[start..next.map_or(text.len(), |(at, _)| at)].to_owned(), next)
        };
        row.push(cell);
        match stop {
            Some((at, false)) => cursor.forward(at + separator.len_utf8(), separator, end),
            Some((at, true)) => {
                rows.push(std::mem::take(&mut row));
                cursor.forward(at + end.len(), separator, end);
            }
            None => {
                rows.push(row);
                break;
            }
        }
    }
    rows
}

/// The separator that gives rows of the most equal length.
fn separator(text: &str, end: &str) -> char {
    let mut best: Option<(char, usize, f64)> = None;
    for separator in SEPARATORS {
        let counts: Vec<usize> = rows(text, separator, end, SAMPLE).iter().map(Vec::len).collect();
        let changes: usize = counts.windows(2).map(|pair| pair[0].abs_diff(pair[1])).sum();
        let mean = counts.iter().sum::<usize>() as f64 / counts.len().max(1) as f64;
        if mean > 1.99 && best.is_none_or(|(_, least, most)| changes <= least && mean > most) {
            best = Some((separator, changes, mean));
        }
    }
    best.map_or(',', |(separator, ..)| separator)
}

fn read(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let end = line_end(text);
    rows(text, separator(text, end), end, usize::MAX)
}

/// Gives repeated names a number: `a`, `a_1`, `a_2`.
fn distinct(names: Vec<String>) -> Vec<String> {
    let mut used: HashSet<String> = names.iter().cloned().collect();
    let mut seen: HashMap<String, usize> = HashMap::new();
    names
        .into_iter()
        .map(|name| {
            let times = seen.entry(name.clone()).or_default();
            *times += 1;
            if *times == 1 {
                return name;
            }
            let fresh = (*times - 1..).map(|number| format!("{name}_{number}")).find(|fresh| !used.contains(fresh)).unwrap_or(name);
            used.insert(fresh.clone());
            fresh
        })
        .collect()
}

pub fn csv_to_json(text: &str) -> Script {
    let mut rows = read(text).into_iter();
    let names = distinct(rows.next().unwrap_or_default());
    let row = |row: Vec<String>| {
        let mut entries = Entries::default();
        let mut extra = vec![];
        for (at, cell) in row.into_iter().enumerate() {
            match names.get(at) {
                Some(name) => entries.set(name.clone(), Val::Str(cell)),
                None => extra.push(Val::Str(cell)),
            }
        }
        if !extra.is_empty() {
            entries.set("__parsed_extra".into(), Val::List(extra));
        }
        Val::Map(entries.rows)
    };
    Ok(pretty(&Val::List(rows.map(row).collect())).into())
}

pub fn csv_to_lists(text: &str) -> Script {
    let rows = read(text).into_iter().map(|row| Val::List(row.into_iter().map(Val::Str).collect()));
    Ok(pretty(&Val::List(rows.collect())).into())
}

pub fn tsv_to_json(text: &str) -> Script {
    let mut lines = text.split('\n').map(|line| line.split('\t'));
    let names: Vec<&str> = lines.next().map(Iterator::collect).unwrap_or_default();
    let row = |line: std::str::Split<'_, char>| {
        let mut entries = Entries::default();
        for (at, cell) in line.enumerate() {
            let name = names.get(at).map_or_else(|| format!("column {}", at + 1), |name| (*name).to_owned());
            entries.set(name, Val::Str(cell.to_owned()));
        }
        Val::Map(entries.rows)
    };
    Ok(compact(&Val::List(lines.map(row).collect())).into())
}

/// The table has the columns of the first record. Texts are written as in JSON.
pub fn json_to_csv(text: &str) -> Script {
    let wrong = || "This needs a JSON list of objects".to_owned();
    let Val::List(rows) = parse(text)? else { return Err(wrong()) };
    let names: Vec<String> = match rows.first() {
        Some(Val::Map(entries)) => entries.iter().map(|(name, _)| name.clone()).collect(),
        Some(Val::List(cells)) => (0..cells.len()).map(|at| at.to_string()).collect(),
        _ => return Err(wrong()),
    };
    let mut lines = vec![names.join(",")];
    for row in rows {
        let cells: HashMap<String, Val> = match row {
            Val::Map(entries) => entries.into_iter().collect(),
            Val::List(cells) => cells.into_iter().enumerate().map(|(at, cell)| (at.to_string(), cell)).collect(),
            _ => return Err(wrong()),
        };
        let line: Vec<String> = names.iter().map(|name| cells.get(name).map(|cell| compact(&without_null(cell))).unwrap_or_default()).collect();
        lines.push(line.join(","));
    }
    Ok(lines.join("\r\n").into())
}

fn without_null(value: &Val) -> Val {
    match value {
        Val::Null => Val::Str(String::new()),
        Val::List(rows) => Val::List(rows.iter().map(without_null).collect()),
        Val::Map(rows) => Val::Map(rows.iter().map(|(key, value)| (key.clone(), without_null(value))).collect()),
        value => value.clone(),
    }
}

/// How wide a cell looks: signs outside of the oldest alphabet count twice, except half-width Japanese.
fn width(text: &str) -> usize {
    text.encode_utf16().map(|unit| if matches!(unit, 0..=0x80 | 0xf8f0..=0xf8f3 | 0xff61..=0xff9f) { 1 } else { 2 }).sum()
}

pub fn markdown_table(text: &str) -> Script {
    let mut lines: Vec<&str> = trimmed(text).split('\n').map(|line| line.trim_end_matches('\r')).collect();
    for line in &mut lines {
        *line = line.strip_prefix('|').unwrap_or(line);
        *line = line.strip_suffix('|').unwrap_or(line);
    }
    let separator = ["|", "\t", "\",\"", ","].into_iter().find(|separator| lines[0].contains(separator));
    if separator == Some("|") && lines.len() > 1 {
        // A Markdown table has a line of dashes there.
        lines.remove(1);
    }
    let split = |line: &&str| -> Vec<String> {
        match separator {
            Some(separator) => line.split(separator).map(|cell| trimmed(cell).to_owned()).collect(),
            None => vec![trimmed(line).to_owned()],
        }
    };
    let mut rows: Vec<Vec<String>> = lines.iter().map(split).collect();
    let columns = rows[0].len();
    for row in &mut rows {
        if row.len() < columns {
            row.resize(columns, String::new());
        }
    }
    // A column needs two signs for ":-".
    let widths: Vec<usize> = (0..columns).map(|at| rows.iter().map(|row| width(&row[at])).max().unwrap_or(0)).map(|width| if width == 1 { 2 } else { width }).collect();
    for cell in rows.iter_mut().flat_map(|row| row.iter_mut().zip(&widths)) {
        let missing = cell.1.saturating_sub(width(cell.0));
        cell.0.extend(std::iter::repeat_n(' ', missing));
    }
    let dashes = widths.iter().map(|width| if *width == 0 { String::new() } else { format!(":{}", "-".repeat(width - 1)) });
    rows.insert(1, dashes.collect());
    Ok(rows.iter().map(|row| format!("| {} |", row.join(" | "))).collect::<Vec<_>>().join("\n").into())
}

/// Turns a list with commas into HTML, and an HTML list back into one with commas.
pub fn html_list(text: &str) -> Script {
    if text.contains("<ul>") {
        let items: Vec<&str> = text.split("<li>").skip(1).map(|item| item.split('<').next().unwrap_or_default()).collect();
        return Ok(items.join(",").into());
    }
    Ok(format!("<ul>\n  <li>{}</li>\n</ul>", text.split(',').collect::<Vec<_>>().join("</li>\n  <li>")).into())
}

/// `a=1&b[]=2`, without any percent codes, as in the original.
pub fn json_to_query(text: &str) -> Script {
    fn scalar(value: &Val) -> String {
        match value {
            Val::Str(text) => text.clone(),
            Val::Num(text) => number(text),
            Val::Bool(flag) => flag.to_string(),
            _ => "null".into(),
        }
    }
    fn query(value: &Val, prefix: Option<&str>) -> String {
        let rows: Vec<(String, &Val)> = match value {
            Val::List(rows) => rows.iter().enumerate().map(|(at, value)| (at.to_string(), value)).collect(),
            Val::Map(rows) => rows.iter().map(|(key, value)| (key.clone(), value)).collect(),
            _ => vec![],
        };
        let part = |(key, value): (String, &Val)| {
            let key = prefix.map_or(key, |prefix| format!("{prefix}[]"));
            if matches!(value, Val::List(_) | Val::Map(_)) { query(value, Some(&key)) } else { format!("{key}={}", scalar(value)) }
        };
        rows.into_iter().map(part).collect::<Vec<_>>().join("&")
    }
    match parse(text)? {
        value @ (Val::List(_) | Val::Map(_)) => Ok(query(&value, None).into()),
        _ => Err("This needs a JSON object or list".into()),
    }
}

pub fn query_to_json(text: &str) -> Script {
    let mut entries = Entries::default();
    for part in super::words::swap(text, r"\[[0-9]?\]=", "=").split('&') {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        let value = Val::Str(super::codes::percent_decoded(value)?);
        let known = entries.has(key).then(|| entries.rows.iter().position(|(name, _)| name == key)).flatten();
        let Some(at) = known else {
            entries.set(key.to_owned(), value);
            continue;
        };
        match &mut entries.rows[at].1 {
            Val::List(values) => values.push(value),
            single => *single = Val::List(vec![std::mem::replace(single, Val::Null), value]),
        }
    }
    Ok(compact(&Val::Map(entries.rows)).into())
}

/// `<string name="a">B</string>` becomes `"a" = "B";`.
pub fn android_to_ios(text: &str) -> Script {
    let line = |line: &str| line.replacen("<string name=", "", 1).replacen("</string>", "\";", 1).replacen('>', " = \"", 1);
    Ok(text.split('\n').map(line).collect::<Vec<_>>().join("\n").into())
}

/// The other way round. Lines without two texts in quotes, such as comments, stay as they are.
pub fn ios_to_android(text: &str) -> Script {
    let line = |line: &str| {
        let texts: Vec<&str> = line.split('"').collect();
        // Text in quotes stands at every second place, and the last quote has to be there.
        match texts.as_slice() {
            [_, name, _, value, _, ..] => format!("<string name=\"{name}\">{value}</string>"),
            _ => line.to_owned(),
        }
    };
    Ok(text.split('\n').filter(|line| !line.is_empty()).map(line).collect::<Vec<_>>().join("\n").into())
}

/// A key or text as it stands in a PHP literal of the original.
pub fn php(value: &Val, depth: usize) -> String {
    let rows: Vec<String> = match value {
        Val::Null => return "null".into(),
        Val::Bool(flag) => return flag.to_string(),
        Val::Num(text) => return number(text),
        Val::Str(text) => return quoted_php(text),
        Val::List(rows) => rows.iter().map(|value| php(value, depth + 1)).collect(),
        Val::Map(rows) => rows.iter().map(|(key, value)| format!("'{}' => {}", key.replace('\\', "\\\\").replace('\'', "\\'"), php(value, depth + 1))).collect(),
    };
    let rows: String = rows.iter().map(|row| format!("{}{row},\n", " ".repeat(4 * (depth + 1)))).collect();
    format!("[\n{rows}{}]", " ".repeat(4 * depth))
}

/// In double quotes PHP would also read `$name` and signs such as `\t` out of a text.
fn quoted_php(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$"))
}
