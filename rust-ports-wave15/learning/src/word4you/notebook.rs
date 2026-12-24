//! The notebook file: Markdown sections, newest first, each closed by a line of three hyphens.
use crate::shared;
use chrono::DateTime;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_port_kit::ui;
use tokio::sync::Mutex;

pub const FILE: &str = "vocabulary_notebook.md";
const LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub text: String,
    pub pronunciation: String,
    pub definition: String,
    pub chinese: String,
    pub examples: Vec<String>,
    pub tip: String,
    pub timestamp: String,
    /// The section as it stands in the file. It identifies the entry.
    pub raw: String,
}

fn wrapped<'a>(line: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let inner = line.strip_prefix(open)?.strip_suffix(close)?.trim();
    (!inner.is_empty()).then_some(inner)
}

impl Entry {
    pub fn parse(section: &str) -> Self {
        let mut entry = Self { raw: section.trim().to_owned(), ..Self::default() };
        for line in section.lines().map(str::trim) {
            if let Some(text) = line.strip_prefix("## ") {
                if entry.text.is_empty() {
                    entry.text = text.trim().into();
                }
            } else if let Some(text) = line.strip_prefix("> ") {
                entry.definition = format!("{} {}", entry.definition, text).trim().into();
            } else if let Some(text) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
                entry.examples.push(text.trim().into());
            } else if let Some(text) = wrapped(line, "<!-- timestamp=", "-->") {
                entry.timestamp = text.into();
            } else if let Some(text) = wrapped(line, "**", "**") {
                entry.chinese = text.into();
            } else if let Some(text) = wrapped(line, "*/", "/*") {
                entry.pronunciation = text.into();
            } else if let Some(text) = wrapped(line, "*", "*") {
                entry.tip = text.into();
            }
        }
        entry
    }

    /// Reads what an AI service wrote. Only the expected parts are kept.
    pub fn from_answer(answer: &str, asked: &str) -> Result<Self, String> {
        let mut entry = Self::parse(answer);
        let clean = |text: &str| ui::clean_line(&text.replace("<!--", "").replace("-->", ""), 4000);
        for part in [&mut entry.text, &mut entry.pronunciation, &mut entry.definition, &mut entry.chinese, &mut entry.tip] {
            *part = clean(part);
        }
        entry.examples = entry.examples.iter().map(|text| clean(text)).filter(|text| !text.is_empty()).take(10).collect();
        if entry.definition.is_empty() && entry.chinese.is_empty() {
            return Err("The AI answer was not understood. Try again.".into());
        }
        if entry.text.is_empty() {
            entry.text = clean(asked);
        }
        entry.timestamp.clear();
        entry.raw.clear();
        Ok(entry)
    }

    pub fn stamp(&mut self) {
        self.timestamp = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string();
    }

    /// A sentence of Compose Words, whose title joins two words.
    pub fn is_sentence(&self) -> bool {
        self.text.contains(" + ")
    }

    fn lines(&self, clean: impl Fn(&str) -> String) -> Vec<String> {
        let mut lines = vec![];
        for (open, text, close) in [("*/", &self.pronunciation, "/*"), ("> ", &self.definition, ""), ("**", &self.chinese, "**")] {
            if !text.is_empty() {
                lines.push(format!("{open}{}{close}", clean(text)));
            }
        }
        if !self.examples.is_empty() {
            let gap = if self.is_sentence() { "\n\n" } else { "\n" };
            lines.push(self.examples.iter().map(|text| format!("- {}", clean(text))).collect::<Vec<_>>().join(gap));
        }
        if !self.tip.is_empty() {
            lines.push(format!("*{}*", clean(&self.tip)));
        }
        lines
    }

    pub fn serialize(&self) -> String {
        let mut lines = vec![format!("## {}", self.text)];
        lines.extend(self.lines(str::to_owned));
        lines.push(format!("<!-- timestamp={} -->", self.timestamp));
        lines.join("\n\n")
    }

    pub fn markdown(&self) -> String {
        let mut lines = vec![format!("# {}", ui::escape_markdown(&self.text))];
        lines.extend(self.lines(ui::escape_markdown));
        if let Ok(time) = DateTime::parse_from_rfc3339(&self.timestamp) {
            lines.push(format!("Saved {}", shared::local_time(time.timestamp_millis(), "%Y-%m-%d %H:%M")));
        }
        lines.join("\n\n")
    }

    pub fn to_json(&self) -> Value {
        json!({
            "text": self.text, "pronunciation": self.pronunciation, "definition": self.definition,
            "chinese": self.chinese, "examples": self.examples, "tip": self.tip,
        })
    }

    pub fn from_json(value: &Value) -> Self {
        let text = |key: &str| ui::text(value, key).to_owned();
        Self {
            text: text("text"),
            pronunciation: text("pronunciation"),
            definition: text("definition"),
            chinese: text("chinese"),
            examples: shared::list(&value["examples"]).iter().filter_map(|e| Some(e.as_str()?.to_owned())).collect(),
            tip: text("tip"),
            ..Self::default()
        }
    }
}

pub fn sections(file: &str) -> Vec<String> {
    let mut sections = vec![String::new()];
    for line in file.trim_start_matches('\u{feff}').lines() {
        if line.trim_end() == "---" {
            sections.push(String::new());
        } else if let Some(section) = sections.last_mut() {
            section.push_str(line);
            section.push('\n');
        }
    }
    sections.iter().map(|section| section.trim().to_owned()).filter(|section| !section.is_empty()).collect()
}

pub fn join(sections: &[String]) -> String {
    sections.iter().map(|section| format!("{section}\n\n---\n")).collect()
}

/// Joins what two computers did to a common older notebook.
pub fn merge(base: &[String], local: &[String], remote: &[String]) -> Vec<String> {
    let kept = local.iter().filter(|s| remote.contains(s) || !base.contains(s));
    let added = remote.iter().filter(|s| !local.contains(s) && !base.contains(s));
    let mut merged: Vec<_> = kept.chain(added).cloned().collect();
    // Newest first. Sections without a time keep their order at the end.
    let time = |section: &String| DateTime::parse_from_rfc3339(&Entry::parse(section).timestamp).ok();
    merged.sort_by_cached_key(|section| std::cmp::Reverse(time(section)));
    merged
}

/// One change of the file at a time.
pub static LOCK: Mutex<()> = Mutex::const_new(());

pub fn read_file(folder: &Path) -> Result<String, String> {
    let path = folder.join(FILE);
    match std::fs::metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Ok(data) if data.is_file() && data.len() <= LIMIT => {}
        _ => return Err("The vocabulary notebook cannot be read".into()),
    }
    std::fs::read_to_string(path).map_err(|_| "The vocabulary notebook cannot be read as text".into())
}

/// Replaces the file in one step, so that a crash leaves the old or the new notebook.
pub fn write_file(folder: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let error = |_| "The vocabulary notebook could not be saved".to_owned();
    std::fs::create_dir_all(folder).map_err(error)?;
    let mut file = tempfile::NamedTempFile::new_in(folder).map_err(error)?;
    file.write_all(text.as_bytes()).map_err(error)?;
    file.persist(folder.join(FILE)).map_err(|failed| error(failed.error))?;
    Ok(())
}

pub async fn read(folder: PathBuf) -> Result<Vec<Entry>, String> {
    let text = tokio::task::spawn_blocking(move || read_file(&folder)).await.map_err(|_| "The notebook cannot be read")??;
    Ok(sections(&text).iter().map(|section| Entry::parse(section)).filter(|entry| !entry.text.is_empty()).collect())
}

/// Removes one section, adds another on top, or both.
pub async fn change(folder: PathBuf, remove: Option<String>, add: Option<String>) -> Result<(), String> {
    let _guard = LOCK.lock().await;
    tokio::task::spawn_blocking(move || {
        let mut all = sections(&read_file(&folder)?);
        if let Some(old) = remove {
            match all.iter().position(|section| *section == old) {
                Some(index) => drop(all.remove(index)),
                None if add.is_none() => return Err("That entry was changed or removed by another program".to_owned()),
                None => {}
            }
        }
        if let Some(new) = add {
            all.insert(0, new);
        }
        write_file(&folder, &join(&all))
    })
    .await
    .map_err(|_| "The vocabulary notebook could not be saved")?
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUSE: &str = "## house\n\n*/haʊs/*\n\n> a building\n\n**房子**\n\n- My house.\n- 我的房子。\n\n*Think of \"home\".*\n\n<!-- timestamp=2025-07-17T14:43:47.940+08:00 -->";

    #[test]
    fn a_section_is_read_and_written_unchanged() {
        let entry = Entry::parse(HOUSE);
        assert_eq!((entry.pronunciation.as_str(), entry.chinese.as_str(), entry.examples.len()), ("haʊs", "房子", 2));
        assert_eq!(entry.serialize(), HOUSE);
        assert_eq!(Entry::parse("## a + b\n\n- x\n\n- y").examples, ["x", "y"]);
        assert_eq!(Entry::parse(""), Entry::default());
    }

    #[test]
    fn an_answer_cannot_break_the_file() {
        let answer = "```markdown\n## hous <!-- timestamp=1 -->\n\n> a --> building\n---\n**房子**\n<!-- timestamp=2 -->\n```";
        let mut entry = Entry::from_answer(answer, "hous").unwrap();
        entry.stamp();
        let file = join(&[entry.serialize()]);
        assert_eq!(sections(&file).len(), 1, "{file}");
        assert_eq!(file.matches("<!--").count(), 1, "{file}");
        assert!(DateTime::parse_from_rfc3339(&Entry::parse(&file).timestamp).is_ok());
        assert!(Entry::from_answer("I cannot help with that.", "x").is_err());
        assert_eq!(Entry::from_answer("> meaning", "слово 😀").unwrap().text, "слово 😀");
    }

    #[test]
    fn details_show_outside_text_as_text() {
        let entry = Entry { text: "a_b".into(), definition: "[x](https://evil.example)".into(), ..Entry::default() };
        assert!(!entry.markdown().contains("[x]("), "{}", entry.markdown());
    }

    #[test]
    fn files_keep_every_section() {
        let file = format!("\u{feff}{HOUSE}\r\n\r\n---\r\nmy own note\r\n");
        let all = sections(&file);
        assert_eq!(all.len(), 2);
        assert_eq!(sections(&join(&all)), all);
        assert!(sections("").is_empty());
    }

    #[test]
    fn merging_keeps_additions_and_deletions_of_both_sides() {
        let at = |name: &str, day: u32| format!("## {name}\n\n<!-- timestamp=2025-01-{day:02}T00:00:00.000+00:00 -->");
        let (a, b, c, d, note) = (at("a", 1), at("b", 2), at("c", 3), at("d", 4), "note".to_owned());
        let base = [b.clone(), a.clone(), note.clone()];
        let local = [d.clone(), b.clone(), note.clone()];
        let remote = [c.clone(), a.clone(), note.clone()];
        assert_eq!(merge(&base, &local, &remote), [d.clone(), c.clone(), note]);
        assert_eq!(merge(&[], &[a.clone(), d.clone()], &[d.clone(), b.clone()]), [d, b, a]);
    }

    #[tokio::test]
    async fn entries_are_replaced_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("word4you");
        change(folder.clone(), None, Some("## a".into())).await.unwrap();
        change(folder.clone(), None, Some("## b".into())).await.unwrap();
        change(folder.clone(), Some("## a".into()), Some("## a\n\n> new".into())).await.unwrap();
        assert_eq!(read_file(&folder).unwrap(), "## a\n\n> new\n\n---\n## b\n\n---\n");
        assert!(change(folder.clone(), Some("## a".into()), None).await.is_err());
        change(folder.clone(), Some("## b".into()), None).await.unwrap();
        let left: Vec<_> = read(folder).await.unwrap().into_iter().map(|e| e.text).collect();
        assert_eq!(left, ["a"]);
    }
}
