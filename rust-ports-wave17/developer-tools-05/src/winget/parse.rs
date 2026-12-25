//! Reading what WinGet prints. It has no machine-readable output, and it translates its headers
//! and labels, so nothing here depends on their words: tables are cut by the line of dashes and
//! by where the columns start.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Package {
    pub name: String,
    pub id: String,
    pub version: String,
    pub available: String,
    pub source: String,
    /// WinGet updates it only when it is named, not together with the others.
    pub explicit: bool,
}

impl Package {
    pub fn key(&self) -> String {
        format!("{}/{}", self.source, self.id.to_lowercase())
    }
}

/// How many columns of a terminal a letter takes. WinGet lines its tables up by this.
fn cells(c: char) -> usize {
    match u32::from(c) {
        0x300..=0x36F | 0x200B..=0x200F | 0xFE00..=0xFE0F => 0,
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x4DBF | 0x4E00..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1F64F | 0x1F900..=0x1F9FF | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// The letters of a line with the terminal column each starts in.
fn placed(line: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    line.chars().scan(0, |at, c| {
        let start = *at;
        *at += cells(c);
        Some((start, c))
    })
}

fn cut(line: &str, from: usize, to: usize) -> String {
    let text: String = placed(line).filter(|(at, _)| (from..to).contains(at)).map(|(_, c)| c).collect();
    text.trim().to_owned()
}

fn is_source(word: &str) -> bool {
    word.eq_ignore_ascii_case("winget") || word.eq_ignore_ascii_case("msstore")
}

/// Where the columns start. A header may itself have a space in it, so a word after a single
/// space starts a column only when that place is empty in every row.
fn columns(header: &str, rows: &[&str]) -> Vec<usize> {
    let letters: Vec<(usize, char)> = placed(header).collect();
    let mut starts = vec![];
    for (index, (at, _)) in letters.iter().enumerate().filter(|(_, (_, c))| *c != ' ') {
        let blank = |back: usize| index.checked_sub(back).is_none_or(|i| letters[i].1 == ' ');
        let free = || rows.iter().all(|row| placed(row).find(|(place, c)| *place < *at && place + cells(*c) >= *at).is_none_or(|(_, c)| c == ' '));
        if index == 0 || blank(1) && (blank(2) || free()) {
            starts.push(*at);
        }
    }
    starts
}

/// Every package in every table of the text. `updates` says that a column between the version
/// and the source is the newer version.
pub fn packages(text: &str, updates: bool) -> Vec<Package> {
    let lines: Vec<&str> = text.lines().collect();
    let dashes = |line: &str| line.len() >= 10 && line.chars().all(|c| c == '-');
    let tables: Vec<usize> = (1..lines.len()).filter(|i| dashes(lines[*i].trim_end())).collect();
    let mut found = vec![];
    for (order, line) in tables.iter().enumerate() {
        let end = tables.get(order + 1).map_or(lines.len(), |next| next - 1);
        let rows: Vec<&str> = lines[line + 1..end].iter().copied().filter(|row| row.split_whitespace().any(is_source)).collect();
        let starts = columns(lines[line - 1], &rows);
        let before = lines[..line - 1].iter().rev().find(|l| !l.trim().is_empty()).copied().unwrap_or_default();
        // Only the English text tells the tables apart; elsewhere they are all shown as one.
        let explicit = before.contains("explicit targeting");
        for row in rows {
            let ends = starts.iter().skip(1).copied().chain([usize::MAX]);
            let parts: Vec<String> = starts.iter().zip(ends).map(|(from, to)| cut(row, *from, to)).collect();
            let Some(source) = parts.iter().rposition(|part| is_source(part)).filter(|at| *at >= 3) else { continue };
            // A shortened ID cannot be used to name the package.
            if parts[1].is_empty() || parts[1].contains(char::is_whitespace) || parts[1].ends_with('…') || parts[1].starts_with('-') {
                continue;
            }
            found.push(Package {
                name: parts[0].trim_end_matches('…').trim().to_owned(),
                id: parts[1].clone(),
                version: parts[2].trim_start_matches(['<', '>']).trim().to_owned(),
                available: if updates && source == 4 { parts[3].clone() } else { String::new() },
                source: parts[source].to_lowercase(),
                explicit,
            });
        }
    }
    found
}

/// The labels and values of `winget show`, with labels as WinGet translated them.
pub fn details(text: &str) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = vec![];
    let start = text.lines().position(|line| line.trim_end().ends_with(']') && line.contains(" [")).map_or(0, |at| at + 1);
    for line in text.lines().skip(start) {
        if line.starts_with(char::is_whitespace) {
            if let Some((_, value)) = found.last_mut().filter(|_| !line.trim().is_empty()) {
                if !value.is_empty() {
                    value.push('\n');
                }
                value.push_str(line.trim());
            }
        } else if let Some((label, value)) = line.split_once([':', '：']) {
            found.push((label.trim().to_owned(), value.trim().to_owned()));
        }
    }
    found.retain(|(label, value)| !label.is_empty() && !value.is_empty());
    found
}

/// The list of `winget show --versions`, newest first.
pub fn versions(text: &str) -> Vec<String> {
    let after = text.lines().skip_while(|line| !(line.len() >= 3 && line.trim_end().chars().all(|c| c == '-'))).skip(1);
    after.map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('-') && !line.contains(char::is_whitespace)).map(str::to_owned).collect()
}

/// The code of the installer itself, which WinGet writes at the end of a line.
pub fn installer_code(text: &str) -> Option<u32> {
    text.lines().rev().find_map(|line| {
        let word = line.trim().rsplit([':', '：']).next()?.trim();
        let code = word.strip_prefix("0x").map_or_else(|| word.parse().ok(), |hex| u32::from_str_radix(hex, 16).ok());
        code.filter(|_| line.contains([':', '：']))
    })
}

/// The packages that fit the search, best first.
pub fn ranked<'a>(all: impl Iterator<Item = &'a Package>, query: &str) -> Vec<&'a Package> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return all.collect();
    }
    let mut fits: Vec<(u8, usize, &Package)> = all
        .filter_map(|package| {
            let (name, id) = (package.name.to_lowercase(), package.id.to_lowercase());
            let words = |text: &str| text.split(|c: char| !c.is_alphanumeric()).any(|word| word.starts_with(&query));
            let score = if name == query || id == query {
                0
            } else if id.split('.').any(|part| part == query) {
                1
            } else if name.starts_with(&query) {
                2
            } else if words(&name) || words(&id) {
                3
            } else if query.split_whitespace().all(|word| name.contains(word) || id.contains(word)) {
                4
            } else {
                return None;
            };
            Some((score, name.chars().count(), package))
        })
        .collect();
    fits.sort_by_key(|(score, length, _)| (*score, *length));
    fits.into_iter().map(|(_, _, package)| package).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table laid out the way WinGet does it.
    fn table(rows: &[&[&str]]) -> String {
        let size = |text: &str| text.chars().map(cells).sum::<usize>();
        let widths: Vec<usize> = (0..rows[0].len()).map(|i| rows.iter().map(|r| size(r[i])).max().unwrap()).collect();
        let line = |row: &&[&str]| {
            let cell = |(i, text): (usize, &&str)| if i + 1 == row.len() { text.to_string() } else { format!("{text}{}", " ".repeat(widths[i] + 1 - size(text))) };
            row.iter().enumerate().map(cell).collect::<String>()
        };
        let mut lines: Vec<String> = rows.iter().map(line).collect();
        lines.insert(1, "-".repeat(widths.iter().sum::<usize>() + widths.len()));
        lines.join("\n") + "\n"
    }

    #[test]
    fn tables_in_any_language_are_read() {
        let text = table(&[&["Name", "Id", "Version", "Match", "Source"], &["Git", "Git.Git", "2.44.0", "", "winget"], &["Проводник 🚀", "A.B", "1", "Tag: git", "msstore"]]);
        let found = packages(&text, false);
        assert_eq!(found.iter().map(|p| (p.name.as_str(), p.id.as_str(), p.version.as_str(), p.source.as_str())).collect::<Vec<_>>(), [
            ("Git", "Git.Git", "2.44.0", "winget"),
            ("Проводник 🚀", "A.B", "1", "msstore"),
        ]);
        let text = table(&[&["名称", "ID", "版本", "可用", "源"], &["115浏览器", "115.115Chrome", "< 36.0", "37.0", "winget"], &["x", "Y.Z", "Unknown", "2", "winget"]]);
        let found = packages(&text, true);
        assert_eq!((found[0].name.as_str(), found[0].id.as_str(), found[0].version.as_str(), found[0].available.as_str()), ("115浏览器", "115.115Chrome", "36.0", "37.0"));
        assert_eq!(found[1].id, "Y.Z");
    }

    #[test]
    fn narrow_headers_and_headers_with_spaces_are_told_apart() {
        let text = table(&[&["Name", "Id", "Version", "Source", "Pin type"], &["jq", "jqlang.jq", "1.8.1", "winget", "Blocking"]]);
        let found = packages(&text, false);
        assert_eq!((found[0].id.as_str(), found[0].source.as_str()), ("jqlang.jq", "winget"));
        let text = table(&[&["Name", "Id", "Version", "Available", "Source"], &["A", "B.C", "1.0.9238", "1.0.9241", "winget"]]);
        assert_eq!(packages(&text, true)[0].available, "1.0.9241");
    }

    #[test]
    fn several_tables_summaries_and_cut_ids() {
        let head: &[&str] = &["Name", "Id", "Version", "Available", "Source"];
        let one = table(&[head, &["Long na…", "A.One", "1", "2", "winget"], &["Cut", "Very.Long.I…", "1", "2", "winget"]]);
        let two = table(&[head, &["Chat", "C.Chat", "1", "3", "winget"]]);
        let text = format!("{one}2 upgrades available.\n\nThe following packages have an upgrade available, but require explicit targeting for upgrade:\n{two}");
        let found = packages(&text, true);
        assert_eq!(found.iter().map(|p| (p.name.as_str(), p.explicit)).collect::<Vec<_>>(), [("Long na", false), ("Chat", true)]);
        for nothing in ["", "No installed package found matching input criteria.", "-----------", "Name\n-----------\n", "a\n-----------\nwinget"] {
            assert!(packages(nothing, true).is_empty(), "{nothing}");
        }
    }

    #[test]
    fn details_keep_their_labels() {
        let text = "Found Имя [A.B]\nVersion: 1.2\nPublisher Url: https://a.b/c\nОписание:\n  one\n  two: x\nEmpty:\nTags:\n  a\n  b\n";
        let found = details(text);
        let brief: Vec<(&str, &str)> = found.iter().map(|(l, v)| (l.as_str(), v.as_str())).collect();
        assert_eq!(brief, [("Version", "1.2"), ("Publisher Url", "https://a.b/c"), ("Описание", "one\ntwo: x"), ("Tags", "a\nb")]);
        assert!(details("").is_empty() && details("  x\n").is_empty());
        assert_eq!(versions("Found Git [Git.Git]\nVersion\n-------\n2.54.0\n2.53.0.3\n\n"), ["2.54.0", "2.53.0.3"]);
        assert!(versions("nothing").is_empty());
    }

    #[test]
    fn installer_codes_are_found() {
        assert_eq!(installer_code("Starting\nInstaller failed with exit code: 1618\n\nlog is at C:\\x\n"), Some(1618));
        assert_eq!(installer_code("安装程序失败，退出代码为：740"), Some(740));
        assert_eq!((installer_code("1618"), installer_code(""), installer_code("код: нет")), (None, None, None));
    }

    #[test]
    fn the_best_match_comes_first() {
        let make = |name: &str, id: &str| Package { name: name.into(), id: id.into(), ..Package::default() };
        let all = [make("Digital", "X.Digital"), make("GitHub Desktop", "GitHub.Desktop"), make("Git Extensions", "E.Git"), make("Git", "Git.Git"), make("Блокнот", "N.N")];
        let ids = |query: &str| ranked(all.iter(), query).iter().map(|p| p.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids("git"), ["Git.Git", "E.Git", "GitHub.Desktop", "X.Digital"]);
        assert_eq!((ids("БЛОК"), ids("desktop github"), ids("🚀").len(), ids(" ").len()), (vec!["N.N"], vec!["GitHub.Desktop"], 0, 5));
    }
}
