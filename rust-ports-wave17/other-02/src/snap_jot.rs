//! Short notes with a time in front, kept in ordinary text files.
use crate::kit::{self, text, After, App, Fault, Row, View};
use chrono::{DateTime, Datelike, Local, Timelike};
use serde_json::{json, Value};
use std::{
    fs,
    io::{ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Larger files are not notes.
const LIMIT: u64 = 5 << 20;

struct Jot;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Jot, ctx, command, op, payload, state).await
}

// ---------------------------------------------------------------- patterns

/// A pattern cut into its letters of time and the text between them.
fn parts(pattern: &str) -> Vec<&str> {
    let mut rest = pattern;
    let mut found = vec![];
    while let Some(first) = rest.chars().next() {
        let token = ["YYYY", "YY", "MM", "DD", "HH", "mm", "ss"].into_iter().find(|token| rest.starts_with(token));
        let (part, after) = rest.split_at(token.map_or(first.len_utf8(), str::len));
        found.push(part);
        rest = after;
    }
    found
}

/// `half` is the time format with AM and PM. Without it, the letter A is left out.
fn stamp(time: &DateTime<Local>, pattern: &str, half: bool) -> String {
    let hour = if half { (time.hour() + 11) % 12 + 1 } else { time.hour() };
    let part = |part: &str| match part {
        "YYYY" => format!("{:04}", time.year()),
        "YY" => format!("{:02}", time.year().rem_euclid(100)),
        "MM" => format!("{:02}", time.month()),
        "DD" => format!("{:02}", time.day()),
        "HH" => format!("{hour:02}"),
        "mm" => format!("{:02}", time.minute()),
        "ss" => format!("{:02}", time.second()),
        "A" if !half => String::new(),
        "A" => if time.hour() < 12 { "AM" } else { "PM" }.into(),
        other => other.to_owned(),
    };
    parts(pattern).into_iter().map(part).collect()
}

/// Fills in `{{date:YYYY-MM-DD}}`.
fn fill(time: &DateTime<Local>, template: &str) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once("{{date:") {
        out.push_str(before);
        match after.split_once("}}").filter(|(pattern, _)| !pattern.is_empty() && !pattern.contains('}')) {
            Some((pattern, after)) => {
                out.push_str(&stamp(time, pattern, false));
                rest = after;
            }
            None => {
                out.push_str("{{date:");
                rest = after;
            }
        }
    }
    out + rest
}

/// Whether a line begins with a time written with `prefix`.
fn is_memo(line: &str, prefix: &str, half: bool) -> bool {
    let mut rest = line;
    for part in parts(prefix) {
        let digits = match part {
            "YYYY" => 4,
            "YY" | "MM" | "DD" | "HH" | "mm" | "ss" => 2,
            "A" if !half => 0,
            "A" => {
                let Some(after) = rest.strip_prefix("AM").or_else(|| rest.strip_prefix("PM")) else { return false };
                rest = after;
                continue;
            }
            other => {
                let Some(after) = rest.strip_prefix(other) else { return false };
                rest = after;
                continue;
            }
        };
        if rest.len() < digits || !rest.bytes().take(digits).all(|b| b.is_ascii_digit()) {
            return false;
        }
        rest = &rest[digits..];
    }
    !line.trim().is_empty()
}

fn without_dash(line: &str) -> &str {
    line.strip_prefix("- ").unwrap_or(line)
}

// ---------------------------------------------------------------- files

struct Notes {
    folder: PathBuf,
    template: Option<PathBuf>,
    format: String,
    prefix: String,
    half: bool,
}

/// What went wrong with a file, without its path.
fn trouble(what: &str, error: &std::io::Error) -> Fault {
    let reason = match error.kind() {
        ErrorKind::NotFound => "It does not exist.",
        ErrorKind::PermissionDenied => "Access was denied. It may be a folder, or open in another program.",
        ErrorKind::InvalidData => "It is not a text file.",
        ErrorKind::StorageFull => "The disk is full.",
        _ => "The disk reported an error.",
    };
    Fault::titled(&format!("{what} Cannot Be Used"), reason)
}

fn expand(raw: &str) -> PathBuf {
    match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => dirs::home_dir().unwrap_or_default().join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(raw),
    }
}

fn read(path: &Path) -> std::io::Result<String> {
    let file = fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let mut content = String::new();
    file.take(LIMIT + 1).read_to_string(&mut content)?;
    if content.len() as u64 > LIMIT { Err(ErrorKind::InvalidData.into()) } else { Ok(content) }
}

/// Adds text at the end, on a line of its own.
fn append(path: &Path, addition: &str) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new().read(true).append(true).create(true).open(path)?;
    let mut last = *b"\n";
    if file.metadata()?.len() > 0 {
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
    }
    // One write, so a note never arrives in parts.
    let gap = if last == *b"\n" { "" } else { "\n" };
    file.write_all(format!("{gap}{addition}").as_bytes())
}

impl Notes {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let raw = kit::setting(payload, "directory").ok_or_else(|| Fault::setup("Folder Missing", "Choose the folder for your notes in the settings."))?;
        let folder = expand(raw);
        if !folder.is_dir() {
            return Err(Fault::setup("Folder Not Found", "The folder for your notes does not exist. Choose another one in the settings."));
        }
        let preferences = &payload["preferences"];
        Ok(Self {
            folder,
            template: kit::setting(payload, "template").map(expand),
            format: kit::setting(payload, "format").unwrap_or("YYYY-MM-DD.md").to_owned(),
            // Spaces at its ends belong to the prefix.
            prefix: ui::bounded(preferences["prefix"].as_str().unwrap_or("- HH:mm "), 500).replace(['\n', '\t'], " "),
            half: preferences["timeFormat"] == "12",
        })
    }

    fn today(&self, now: &DateTime<Local>) -> PathBuf {
        self.folder.join(stamp(now, &self.format, false))
    }

    fn line(&self, now: &DateTime<Local>, memo: &str) -> String {
        // With a 12-hour clock a time needs its AM or PM.
        let extra = if self.half && !self.prefix.contains('A') { "A " } else { "" };
        stamp(now, &format!("{}{extra}", self.prefix), self.half) + memo
    }

    fn template(&self, now: &DateTime<Local>) -> Result<String, Fault> {
        let Some(path) = &self.template else { return Ok(String::new()) };
        let content = read(path).map_err(|error| Fault { settings: true, ..trouble("The Template", &error) })?;
        Ok(fill(now, &content))
    }

    /// Makes today's file unless it exists.
    fn create(&self, path: &Path, content: &str) -> Result<(), Fault> {
        if let Some(parent) = path.parent() {
            // The format of the file name may contain folders.
            fs::create_dir_all(parent).map_err(|error| trouble("The Folder", &error))?;
        }
        match fs::OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(mut file) => file.write_all(content.as_bytes()).map_err(|error| trouble("The Note", &error)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(trouble("The Note", &error)),
        }
    }

    fn save(&self, memo: &str) -> Result<String, Fault> {
        let now = Local::now();
        let (path, line) = (self.today(&now), self.line(&now, memo));
        if path.exists() {
            append(&path, &line).map_err(|error| trouble("The Note", &error))?;
        } else {
            let start = self.template(&now)?;
            self.create(&path, &format!("{start}\n{line}"))?;
        }
        Ok(line)
    }

    /// Today's file and its memos, the newest first, with their line numbers.
    fn daily(&self) -> Result<(PathBuf, Vec<Value>), Fault> {
        let now = Local::now();
        let path = self.today(&now);
        if !path.exists() {
            self.create(&path, &self.template(&now)?)?;
        }
        let content = read(&path).map_err(|error| trouble("Today’s Note", &error))?;
        let mut memos: Vec<Value> = content
            .lines()
            .enumerate()
            .filter(|(_, line)| is_memo(line, &self.prefix, self.half))
            .map(|(number, line)| json!({"line": number, "text": line}))
            .collect();
        memos.reverse();
        Ok((path, memos))
    }
}

/// Removes one line, but only while it still says the same.
fn remove(path: &Path, number: usize, expected: &str) -> Result<(), Fault> {
    let content = read(path).map_err(|error| trouble("The Note", &error))?;
    let mut lines: Vec<&str> = content.split_inclusive('\n').collect();
    if lines.get(number).map(|line| line.trim_end_matches(['\n', '\r'])) != Some(expected) {
        return Err(Fault::titled("The Note Has Changed", "Nothing was deleted. Refresh and try again."));
    }
    lines.remove(number);
    fs::write(path, lines.concat()).map_err(|error| trouble("The Note", &error))
}

fn files(folder: &Path) -> Result<Vec<Value>, Fault> {
    let entries = fs::read_dir(folder).map_err(|error| Fault { settings: true, ..trouble("The Folder", &error) })?;
    let mut names: Vec<(String, String)> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_file())
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path().to_string_lossy().into_owned()))
        .collect();
    names.sort();
    names.reverse();
    Ok(names.into_iter().take(5000).map(|(name, path)| json!({"name": name, "path": path})).collect())
}

/// The lines of a note that start with a dash, the last one first.
fn points(path: &Path) -> Result<Vec<Value>, Fault> {
    let content = read(path).map_err(|error| trouble("The File", &error))?;
    let mut lines: Vec<Value> = content.lines().filter(|line| line.starts_with("- ")).map(|line| json!({"text": line})).collect();
    lines.reverse();
    Ok(lines)
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, Fault> + Send + 'static) -> Result<T, Fault> {
    tokio::task::spawn_blocking(work).await.map_err(|_| Fault::from("The files could not be read"))?
}

// ---------------------------------------------------------------- screens

fn memo_form(view: &mut View) -> (String, Value) {
    let memo = kit::field("TextArea", "memo", "Memo", json!(""), json!({"placeholder": "What is on your mind?", "autoFocus": true}));
    let actions = vec![view.submit("Save Memo", "save", Value::Null), view.action("Open Settings", "settings", Value::Null)];
    ("Jot Down".into(), kit::form(vec![memo], actions))
}

/// The memos of a file; those of today can also be deleted and added to.
fn memos(screen: &Value, view: &mut View) -> (String, Value) {
    let (path, today) = (text(screen, "path"), text(screen, "kind") == "dailyNote");
    let query = text(screen, "query");
    let (found, more) = kit::visible(screen, kit::array(&screen["rows"]).iter(), |row| text(row, "text").to_owned());
    let mut rows = vec![];
    for (index, memo) in found.iter().enumerate() {
        let whole = without_dash(text(memo, "text"));
        let mut actions = vec![view.action("Show Details", "push", json!({"kind": "memo-page", "text": whole}))];
        if today {
            actions.push(kit::danger(view, "Delete Memo", "delete", (*memo).clone()));
        }
        actions.push(view.action("Open File", "open-file", path));
        actions.push(kit::refresh(view));
        rows.push(Row { id: &format!("m-{index}"), title: whole, actions, ..Row::default() }.build());
    }
    if today && !query.is_empty() {
        let actions = vec![view.action("Add to Daily Note", "add", Value::Null)];
        rows.push(Row { id: "add", title: "Add to Daily Note", subtitle: query, icon: kit::icon("plus", "green"), actions, ..Row::default() }.build());
    } else if rows.is_empty() {
        let hint = if today { "Type something to add it." } else { "Lines that start with a dash appear here." };
        let actions = [view.action("Open File", "open-file", path), kit::refresh(view)];
        rows.push(ui::empty("List.EmptyView", if query.is_empty() { "No Memos" } else { "No Match" }, hint, &actions));
    }
    let (title, hint) = if today { ("Daily Note", "Search or add to the daily note") } else { (text(screen, "name"), "Search memos") };
    (title.into(), kit::list(rows, kit::props(screen, hint, more)))
}

impl App for Jot {
    fn home(&self, command: &str) -> Value {
        if command == "memo" { json!({"kind": command}) } else { json!({"kind": command, "search": "here"}) }
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if kind == "memo-page" {
            return Ok(());
        }
        let notes = Notes::new(payload)?;
        match kind.as_str() {
            "dailyNote" => {
                let (path, rows) = blocking(move || notes.daily()).await?;
                (screen["path"], screen["rows"]) = (json!(path.to_string_lossy()), json!(rows));
            }
            "listFiles" => screen["rows"] = json!(blocking(move || files(&notes.folder)).await?),
            "note" => {
                let path = PathBuf::from(text(screen, "path"));
                screen["rows"] = json!(blocking(move || points(&path)).await?);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "memo" => memo_form(view),
            "listFiles" => {
                let (found, more) = kit::visible(screen, kit::array(&screen["rows"]).iter(), |row| text(row, "name").to_owned());
                let mut rows: Vec<Value> = found
                    .into_iter()
                    .map(|file| {
                        let (name, path) = (text(file, "name"), text(file, "path"));
                        let actions = vec![
                            view.action("View Content", "push", json!({"kind": "note", "search": "here", "name": name, "path": path})),
                            view.action("Open File", "open-file", path),
                            kit::refresh(view),
                        ];
                        Row { id: name, title: name, icon: kit::icon("document", "secondary"), actions, ..Row::default() }.build()
                    })
                    .collect();
                if rows.is_empty() {
                    rows.push(ui::empty("List.EmptyView", "No Files", "The folder for notes has no matching file.", &[kit::refresh(view)]));
                }
                ("Search Notes".into(), kit::list(rows, kit::props(screen, "Search notes", more)))
            }
            "memo-page" => {
                let memo = text(screen, "text");
                ("Memo".into(), kit::detail(memo, vec![], vec![kit::copy(view, "Copy Text", memo, "Text Copied")]))
            }
            _ => memos(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "open-file" => {
                kit::open_file(ctx, data.as_str().unwrap_or_default()).await?;
                Ok(After::Stay)
            }
            "save" => {
                let memo = text(&payload["formValues"], "memo").trim_end().to_owned();
                if memo.trim().is_empty() {
                    return Err(Fault::titled("Nothing to Save", "Write something first"));
                }
                let notes = Notes::new(payload)?;
                let line = blocking(move || notes.save(&memo)).await?;
                Ok(After::Left(format!("Memo Saved: {}", ui::clean_line(&line, 200))))
            }
            "add" => {
                let query = text(screen, "query").to_owned();
                let notes = Notes::new(payload)?;
                let work = move || {
                    let now = Local::now();
                    let line = notes.line(&now, &query);
                    // At midnight a new day begins, also for a list that is still open.
                    let (path, _) = notes.daily()?;
                    append(&path, &format!("{line}\n")).map_err(|error| trouble("The Note", &error))
                };
                blocking(work).await?;
                screen["query"] = json!("");
                Ok(After::Changed("Memo Saved".into()))
            }
            "delete" => {
                let line = text(&data, "text").to_owned();
                if !kit::confirm(ctx, "Delete this memo?", without_dash(&line), "Delete").await? {
                    return Ok(After::Stay);
                }
                let (path, number) = (PathBuf::from(text(screen, "path")), data["line"].as_u64().map_or(usize::MAX, |n| n as usize));
                blocking(move || remove(&path, number, &line)).await?;
                Ok(After::Changed("Memo Deleted".into()))
            }
            _ => Ok(After::Stay),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(hour: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2024, 3, 4, hour, 5, 6).unwrap()
    }

    fn notes(folder: &Path, half: bool, prefix: &str) -> Notes {
        Notes { folder: folder.into(), template: None, format: "YYYY-MM-DD.md".into(), prefix: prefix.into(), half }
    }

    #[test]
    fn patterns_are_filled_in() {
        assert_eq!(stamp(&at(15), "YYYY/YY-MM-DD HH:mm:ss A", false), "2024/24-03-04 15:05:06 ");
        assert_eq!([0, 11, 12, 23].map(|hour| stamp(&at(hour), "HH A", true)), ["12 AM", "11 AM", "12 PM", "11 PM"]);
        assert_eq!(fill(&at(9), "# {{date:YYYY-MM-DD}} 👋 {{date:}} {{date:DD"), "# 2024-03-04 👋 {{date:}} {{date:DD");
    }

    #[test]
    fn a_prefix_recognises_its_lines() {
        let folder = Path::new("");
        for (half, prefix) in [(false, "- HH:mm "), (true, "- HH:mm "), (true, "- HH:mm A "), (false, "* HH:mm:ss A > "), (false, "[YYYY-MM-DD] "), (false, "")] {
            let line = notes(folder, half, prefix).line(&at(15), "Привет");
            assert!(is_memo(&line, prefix, half), "{line}");
            assert!(prefix.is_empty() || !is_memo("Привет 👋", prefix, half));
        }
        assert_eq!(notes(folder, true, "- HH:mm ").line(&at(15), "x"), "- 03:05 PM x");
        assert!(!is_memo("- 1Привет", "- HH:mm ", false) && !is_memo("- 12", "- HH:mm ", false) && !is_memo("", "", false));
    }

    #[test]
    fn notes_are_added_and_only_the_right_line_goes() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.md");
        fs::write(&path, "# Title\r\n- 10:00 same\r\ntext\r\n- 10:00 same").unwrap();
        append(&path, "- 11:00 new\n").unwrap();
        remove(&path, 1, "- 10:00 same").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "# Title\r\ntext\r\n- 10:00 same\n- 11:00 new\n");
        for (number, line) in [(0, "- 10:00 same"), (99, "x"), (usize::MAX, "x")] {
            assert_eq!(remove(&path, number, line).unwrap_err().title, "The Note Has Changed");
        }
        fs::write(&path, [0xff, 0xfe, b'\n']).unwrap();
        assert!(remove(&path, 0, "x").is_err());
        assert_eq!(fs::read(&path).unwrap(), [0xff, 0xfe, b'\n']);
    }

    #[test]
    fn a_new_file_starts_with_the_template() {
        let folder = tempfile::tempdir().unwrap();
        let template = folder.path().join("template");
        fs::write(&template, "Day {{date:YYYY}}").unwrap();
        let notes = Notes { template: Some(template), format: "sub/YYYY.md".into(), ..notes(folder.path(), false, "- ") };
        assert_eq!(notes.save("one").unwrap(), "- one");
        notes.save("two").unwrap();
        let year = Local::now().year();
        let content = fs::read_to_string(folder.path().join(format!("sub/{year}.md"))).unwrap();
        assert_eq!(content, format!("Day {year}\n- one\n- two"));
        let (_, memos) = notes.daily().unwrap();
        assert_eq!(memos, [json!({"line": 2, "text": "- two"}), json!({"line": 1, "text": "- one"})]);
    }
}
