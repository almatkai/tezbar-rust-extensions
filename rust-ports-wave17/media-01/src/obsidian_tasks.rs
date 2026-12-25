//! Obsidian Tasks: the open tasks of one Markdown file, in the format of the Tasks plugin.
//!
//! Only the line of a task is ever changed. A task is found again by its line number and its full
//! text, so a file that was edited in between is never changed in the wrong place.
use crate::{
    shared::{self, blocking, change_top, entered, field, pop, push, query, top, Step},
    tray::{Entry, Menu},
};
use chrono::{Datelike, Days, Local, Months, NaiveDate};
use regex::Regex;
use serde_json::{json, Value};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::form_urlencoded;

const LARGEST: u64 = 20 * 1024 * 1024;
/// The app takes at most 128 entries in a menu, and each task needs ten.
const IN_MENU: usize = 11;
const IN_LIST: usize = 100;
const NONE: &str = "none";

/// Name, title and marker, the most important first.
const PRIORITIES: [(&str, &str, &str); 5] = [
    ("highest", "Highest", "🔺"),
    ("high", "High", "⏫"),
    ("medium", "Medium", "🔼"),
    ("low", "Low", "🔽"),
    ("lowest", "Lowest", "⏬"),
];

// ---- One task ----

fn pattern(text: &str) -> Option<Regex> {
    Regex::new(text).ok()
}

struct Patterns {
    task: Regex,
    priority: Regex,
    date: Regex,
    repeat: Regex,
    block: Regex,
    tag: Regex,
}

static PATTERNS: LazyLock<Option<Patterns>> = LazyLock::new(|| {
    Some(Patterns {
        task: pattern(r"^(\s*[-*+] )\[([ xX])\] (.*)$")?,
        priority: pattern(r"[🔺⏫🔼🔽⏬]\x{FE0F}?")?,
        date: pattern(r"([📅📆🗓⏳⌛🛫✅])\x{FE0F}? *(\d{4}-\d{2}-\d{2})")?,
        repeat: pattern(r"🔁\x{FE0F}? *([a-zA-Z0-9, !]+)")?,
        block: pattern(r"\s\^[A-Za-z0-9-]+\s*$")?,
        tag: pattern(r#"(?:^|\s)#([^\s#!@$%^&*(),.?":{}|<>]+)"#)?,
    })
});

#[derive(Clone, Debug, Default, PartialEq)]
struct Task {
    /// The place in the file and the unchanged line.
    line: usize,
    raw: String,
    /// Indentation and list marker.
    start: String,
    completed: bool,
    text: String,
    /// The place in `PRIORITIES`.
    priority: Option<usize>,
    repeat: String,
    begins: Option<NaiveDate>,
    scheduled: Option<NaiveDate>,
    due: Option<NaiveDate>,
    done: Option<NaiveDate>,
    /// ` ^id`, which other notes link to.
    block: String,
}

/// Removes a part of a text together with the space that separated it.
fn cut(text: &mut String, range: std::ops::Range<usize>) {
    let before = text.get(..range.start).unwrap_or_default().trim_end().to_owned();
    let after = text.get(range.end..).unwrap_or_default().trim_start();
    let gap = if before.is_empty() || after.is_empty() { "" } else { " " };
    *text = format!("{before}{gap}{after}");
}

impl Task {
    /// Reads the text behind the checkbox.
    fn describe(&mut self, text: &str) {
        let Some(patterns) = PATTERNS.as_ref() else {
            self.text = text.to_owned();
            return;
        };
        let mut text = text.to_owned();
        if let Some(found) = patterns.block.find(&text).map(|found| found.range()) {
            self.block = text.get(found.clone()).unwrap_or_default().trim_end().to_owned();
            text.truncate(found.start);
        }
        if let Some((range, marker)) = patterns.priority.find(&text).map(|found| (found.range(), found.as_str().chars().next())) {
            self.priority = PRIORITIES.iter().position(|(_, _, known)| marker.is_some_and(|marker| known.starts_with(marker)));
            cut(&mut text, range);
        }
        // Dates that do not exist, and second ones, stay in the text.
        let mut from = 0;
        while let Some(found) = patterns.date.captures_at(&text, from) {
            let (Some(all), Some(marker), Some(date)) = (found.get(0), found.get(1), found.get(2)) else { break };
            let slot = match marker.as_str() {
                "🛫" => &mut self.begins,
                "⏳" | "⌛" => &mut self.scheduled,
                "✅" => &mut self.done,
                _ => &mut self.due,
            };
            match date.as_str().parse::<NaiveDate>() {
                Ok(date) if slot.is_none() => {
                    *slot = Some(date);
                    let range = all.range();
                    from = 0;
                    cut(&mut text, range);
                }
                _ => from = all.end(),
            }
        }
        if let Some((range, rule)) = patterns.repeat.captures(&text).and_then(|found| Some((found.get(0)?.range(), found.get(1)?.as_str().trim().to_owned()))) {
            if !rule.is_empty() {
                self.repeat = rule;
                cut(&mut text, range);
            }
        }
        self.text = text.trim().to_owned();
    }

    fn parse(raw: &str, line: usize) -> Option<Self> {
        let found = PATTERNS.as_ref()?.task.captures(raw)?;
        let mut task = Self {
            line,
            raw: raw.to_owned(),
            start: found.get(1)?.as_str().to_owned(),
            completed: !found.get(2)?.as_str().trim().is_empty(),
            ..Self::default()
        };
        task.describe(found.get(3)?.as_str());
        Some(task)
    }

    /// The line in the order in which the Tasks plugin writes it.
    fn format(&self) -> String {
        let mut out = format!("{}[{}] {}", self.start, if self.completed { "x" } else { " " }, self.text);
        let mut add = |marker: &str, value: &str| {
            let gap = if out.ends_with(' ') { "" } else { " " };
            let space = if value.is_empty() { "" } else { " " };
            out.push_str(&format!("{gap}{marker}{space}{value}"));
        };
        if let Some((_, _, marker)) = self.priority.and_then(|priority| PRIORITIES.get(priority)) {
            add(marker, "");
        }
        if !self.repeat.is_empty() {
            add("🔁", &self.repeat);
        }
        for (marker, date) in [("🛫", self.begins), ("⏳", self.scheduled), ("📅", self.due), ("✅", self.done.filter(|_| self.completed))] {
            if let Some(date) = date {
                add(marker, &date.to_string());
            }
        }
        out + &self.block
    }

    fn title(&self) -> &str {
        if self.text.is_empty() { "Task without a description" } else { &self.text }
    }

    fn tags(&self) -> Vec<String> {
        tags(&self.text)
    }

    /// What identifies the task in an action.
    fn place(&self) -> Value {
        json!({"line": self.line, "raw": self.raw})
    }

    fn order(&self) -> impl Ord {
        let late = |date: Option<NaiveDate>| date.unwrap_or(NaiveDate::MAX);
        (self.priority.unwrap_or(PRIORITIES.len() - 1), late(self.due), late(self.scheduled), late(self.begins), self.line)
    }

    fn finish(&mut self, today: NaiveDate) {
        self.completed = true;
        self.done = Some(today);
    }
}

fn tags(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for found in PATTERNS.iter().flat_map(|patterns| patterns.tag.captures_iter(text)) {
        if let Some(tag) = found.get(1).map(|tag| tag.as_str().to_owned()).filter(|tag| !out.contains(tag)) {
            out.push(tag);
        }
    }
    out
}

/// "work, #my home" becomes `work` and `my-home`.
fn typed_tags(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for tag in raw.split(',') {
        let tag = tag.trim().trim_start_matches('#').split_whitespace().collect::<Vec<_>>().join("-");
        if !tag.is_empty() && !out.contains(&tag) {
            out.push(tag);
        }
    }
    out
}

fn add_tags(text: &mut String, wanted: &[String]) {
    let known = tags(text);
    for tag in wanted.iter().filter(|tag| !known.contains(tag)) {
        text.push_str(&format!(" #{tag}"));
    }
}

fn remove_tag(text: &mut String, tag: &str) {
    let found = PATTERNS.as_ref().and_then(|patterns| patterns.tag.captures_iter(text).find(|found| found.get(1).is_some_and(|found| found.as_str() == tag)));
    if let Some(range) = found.and_then(|found| Some(found.get(1)?.range())) {
        cut(text, range.start.saturating_sub(1)..range.end);
    }
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

fn day(date: NaiveDate) -> String {
    date.format("%b %-d, %Y").to_string()
}

/// A date as people type it. A day without a year is the next one that comes.
fn when(raw: &str, today: NaiveDate) -> Option<NaiveDate> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    const NUMBERS: [&str; 11] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];
    const WEEKDAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    let raw = raw.trim().to_lowercase().replace(',', " ");
    if let Some(date) = raw.get(..10).filter(|date| date.contains('-')).and_then(|date| date.parse().ok()) {
        // A date field may add a time behind the date.
        return raw.get(10..).filter(|rest| rest.is_empty() || rest.starts_with(['t', ' '])).map(|_| date);
    }
    let words: Vec<&str> = raw.split_whitespace().skip_while(|word| matches!(*word, "on" | "by" | "due" | "this" | "in" | "the")).collect();
    let named = |word: &str, names: &[&str]| -> Option<u32> {
        let place = names.iter().position(|name| word.starts_with(name))?;
        u32::try_from(place).ok()
    };
    let weekday = |word: &str| named(word, &WEEKDAYS).filter(|_| word.len() == 3 || word.ends_with("day") || matches!(word, "tues" | "wednes" | "thur" | "thurs")).map(u64::from);
    let month = |word: &str| named(word, &MONTHS).filter(|_| word.chars().all(char::is_alphabetic)).map(|month| month + 1);
    let digits = |word: &str| -> Option<u32> { word.trim_end_matches(|c: char| c.is_ascii_alphabetic()).parse().ok() };
    let number = |word: &str| -> Option<u32> {
        if matches!(word, "a" | "an") { Some(1) } else { word.parse().ok().or_else(|| u32::try_from(NUMBERS.iter().position(|name| *name == word)?).ok()) }
    };
    let next = |month: u32, day: u32| (0..=8).filter_map(|years| NaiveDate::from_ymd_opt(today.year() + years, month, day)).find(|date| *date >= today);
    let year = |word: &str| word.parse::<i32>().ok().map(|year| if year < 100 { year + 2000 } else { year }).filter(|year| (1900..=9999).contains(year));
    let since_monday = u64::from(today.weekday().num_days_from_monday());
    let later = |amount: u32, unit: &str| match unit.trim_end_matches('s') {
        "day" => today.checked_add_days(Days::new(amount.into())),
        "week" => today.checked_add_days(Days::new(u64::from(amount) * 7)),
        "month" => today.checked_add_months(Months::new(amount)),
        "year" => today.checked_add_months(Months::new(amount.checked_mul(12)?)),
        _ => None,
    };
    match words.as_slice() {
        ["today" | "tod" | "tonight"] => Some(today),
        ["tomorrow" | "tmr" | "tmrw"] => today.succ_opt(),
        ["yesterday"] => today.pred_opt(),
        ["day", "after", "tomorrow"] => today.checked_add_days(Days::new(2)),
        ["weekend"] => when("saturday", today.pred_opt()?),
        ["next", unit @ ("week" | "month" | "year")] => later(1, unit),
        // The day in the week that starts on the next Monday.
        ["next", word] => today.checked_add_days(Days::new(7 - since_monday + weekday(word)?)),
        [amount, unit] | [amount, unit, "from", "now"] if number(amount).is_some() && later(0, unit).is_some() => later(number(amount)?, unit),
        [one] => {
            if let Some(wanted) = weekday(one) {
                let ahead = (wanted + 7 - since_monday) % 7;
                return today.checked_add_days(Days::new(if ahead == 0 { 7 } else { ahead }));
            }
            // 12/25 is American, 25.12 is European.
            let (separator, american) = if one.contains('/') { ('/', true) } else { ('.', false) };
            let parts: Vec<&str> = one.trim_end_matches('.').split(separator).collect();
            let (first, second, rest) = match parts.as_slice() {
                [first, second] => (first, second, None),
                [first, second, rest] => (first, second, Some(year(rest)?)),
                _ => return None,
            };
            let (first, second) = (first.parse().ok()?, second.parse().ok()?);
            let (month, day) = if american { (first, second) } else { (second, first) };
            rest.map_or_else(|| next(month, day), |year| NaiveDate::from_ymd_opt(year, month, day))
        }
        [a, b] | [a, "of", b] => {
            let (month, day) = month(a).zip(digits(b)).or_else(|| month(b).zip(digits(a)))?;
            next(month, day)
        }
        [a, b, c] | [a, "of", b, c] => {
            let (month, day) = month(a).zip(digits(b)).or_else(|| month(b).zip(digits(a)))?;
            NaiveDate::from_ymd_opt(year(c)?, month, day)
        }
        _ => None,
    }
}

// ---- The file ----

static WRITING: Mutex<()> = Mutex::new(());

fn file(preferences: &Value) -> Result<PathBuf, String> {
    let path = shared::expand_home(ui::text(preferences, "filePath"));
    if path.is_absolute() { Ok(path) } else { Err("Choose your tasks file in the extension settings.".into()) }
}

/// The text of the file, or nothing when it does not exist yet.
fn read(path: &Path) -> Result<Option<String>, String> {
    match std::fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Your tasks file could not be opened. Check it in the extension settings.".into()),
        Ok(info) if !info.is_file() => return Err("The tasks file is not a file. Choose another one in the extension settings.".into()),
        Ok(info) if info.len() > LARGEST => return Err("Your tasks file is too large".into()),
        Ok(_) => {}
    }
    let bytes = std::fs::read(path).map_err(|_| "Your tasks file could not be read")?;
    String::from_utf8(bytes).map(Some).map_err(|_| "Your tasks file is not a UTF-8 text file, so Tezbar does not touch it.".into())
}

/// Replaces the file in one step and keeps its permissions.
fn write(path: &Path, text: &str) -> Result<(), String> {
    let save = || -> std::io::Result<()> {
        // A link stays a link; the file behind it changes.
        let target = if path.exists() { path.canonicalize()? } else { path.to_owned() };
        let folder = target.parent().unwrap_or(Path::new("."));
        let mut temp = tempfile::Builder::new().prefix(".tezbar-").tempfile_in(folder)?;
        temp.write_all(text.as_bytes())?;
        temp.as_file().sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target).map_or_else(|_| std::fs::Permissions::from_mode(0o644), |info| info.permissions());
            temp.as_file().set_permissions(mode)?;
        }
        temp.persist(&target)?;
        Ok(())
    };
    save().map_err(|error| format!("Your tasks file could not be saved: {error}"))
}

fn without_end(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

/// All tasks outside of the properties at the top and of code blocks.
fn tasks(text: &str) -> Vec<Task> {
    let lines: Vec<&str> = text.trim_start_matches('\u{feff}').split_inclusive('\n').map(without_end).collect();
    let is_edge = |line: &&str| matches!(line.trim_end(), "---" | "...");
    let skipped = match lines.first() {
        Some(first) if first.trim_end() == "---" => lines.iter().skip(1).position(is_edge).map_or(0, |end| end + 2),
        _ => 0,
    };
    let mut fence: Option<&str> = None;
    let mut out = vec![];
    for (index, line) in lines.iter().enumerate().skip(skipped) {
        let mark = ["```", "~~~"].into_iter().find(|mark| line.trim_start().starts_with(mark));
        match (fence, mark) {
            (None, Some(_)) => fence = mark,
            (Some(open), Some(mark)) if open == mark => fence = None,
            (None, None) => out.extend(Task::parse(line, index)),
            _ => {}
        }
    }
    out
}

/// Changes or, when `change` returns `None`, removes one line.
fn change_line(path: &Path, place: &Value, change: impl FnOnce(Task) -> Result<Option<Task>, String>) -> Result<(), String> {
    const CHANGED: &str = "The tasks file has changed in the meantime. Refresh and try again.";
    let _guard = WRITING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let text = read(path)?.ok_or("Your tasks file no longer exists")?;
    let raw = ui::text(place, "raw");
    let same: Vec<Task> = tasks(&text).into_iter().filter(|task| task.raw == raw).collect();
    let line = shared::int(&place["line"]).and_then(|line| usize::try_from(line).ok());
    let task = match (same.iter().find(|task| Some(task.line) == line), same.as_slice()) {
        (Some(task), _) | (None, [task]) => task.clone(),
        _ => return Err(CHANGED.into()),
    };
    let wanted = task.line;
    let changed = change(task)?;
    let mut out = String::with_capacity(text.len() + 64);
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if index != wanted {
            out.push_str(line);
        } else if let Some(task) = &changed {
            // Only the first line can start with a byte order mark.
            if line.starts_with('\u{feff}') {
                out.push('\u{feff}');
            }
            out.push_str(&task.format());
            out.push_str(line.get(without_end(line).len()..).unwrap_or_default());
        }
    }
    write(path, &out)
}

fn append(path: &Path, task: &Task) -> Result<(), String> {
    let _guard = WRITING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut text = match read(path)? {
        Some(text) => text,
        None if path.parent().is_some_and(Path::is_dir) => {
            format!("# {}\n\n", path.file_stem().unwrap_or_default().to_string_lossy())
        }
        None => return Err("The folder of your tasks file does not exist. Choose another file in the extension settings.".into()),
    };
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push_str(end);
    }
    text.push_str(&task.format());
    text.push_str(end);
    write(path, &text)
}

/// The open tasks that the settings ask for, in their order.
fn open_tasks(text: &str, preferences: &Value, today: NaiveDate) -> Vec<Task> {
    let is_current = |task: &Task| [task.due, task.scheduled].into_iter().flatten().any(|date| date <= today);
    let mut all: Vec<Task> = tasks(text).into_iter().filter(|task| !task.completed && (preferences["showOnlyCurrent"] != true || is_current(task))).collect();
    if preferences["sortByPriority"] == true {
        all.sort_by_key(|task| task.priority.unwrap_or(PRIORITIES.len()));
    }
    all
}

async fn load(preferences: &Value) -> Result<Vec<Task>, String> {
    let (path, preferences) = (file(preferences)?, preferences.clone());
    blocking(move || {
        let text = read(&path)?.ok_or("Your tasks file does not exist yet. It is created when you add the first task.")?;
        Ok(open_tasks(&text, &preferences, today()))
    })
    .await
}

async fn change(preferences: &Value, place: Value, work: impl FnOnce(Task) -> Result<Option<Task>, String> + Send + 'static) -> Result<(), String> {
    let path = file(preferences)?;
    blocking(move || change_line(&path, &place, work)).await
}

async fn add(preferences: &Value, task: Task) -> Result<(), String> {
    let path = file(preferences)?;
    blocking(move || append(&path, &task)).await
}

async fn mark_done(preferences: &Value, place: Value) -> Result<(), String> {
    change(preferences, place, |mut task| {
        task.finish(today());
        Ok(Some(task))
    })
    .await
}

/// Asks first; returns whether the task was deleted.
async fn delete(ctx: &ExtensionContext, preferences: &Value, place: Value) -> Result<bool, String> {
    let name = Task::parse(ui::text(&place, "raw"), 0).map(|task| shared::clip(task.title(), 100)).unwrap_or_default();
    if !shared::confirm(ctx, "Delete this task?", &format!("“{name}” is removed from your tasks file."), "Delete").await? {
        return Ok(false);
    }
    change(preferences, place, |_| Ok(None)).await?;
    Ok(true)
}

async fn open_in_obsidian(ctx: &ExtensionContext, preferences: &Value) -> Result<(), String> {
    let path = file(preferences)?;
    let encoded = form_urlencoded::byte_serialize(path.to_string_lossy().as_bytes()).collect::<String>().replace('+', "%20");
    ui::checked(sdk::open(ctx, &format!("obsidian://open?path={encoded}")).await?, "Obsidian could not be opened")?;
    Ok(())
}

// ---- The menu ----

fn marker(task: &Task) -> &'static str {
    task.priority.and_then(|priority| PRIORITIES.get(priority)).map_or("⚪", |(_, _, marker)| marker)
}

/// Minutes between two drawings of the menu.
pub fn pause(preferences: &Value) -> u64 {
    ui::text(preferences, "refreshIntervalInMinutes").trim().parse().unwrap_or(1).clamp(1, 1440)
}

fn menu_of(tasks: Result<Vec<Task>, String>, preferences: &Value) -> Menu {
    let tooltip = "Obsidian Tasks".to_owned();
    let end = [
        Entry::Separator,
        Entry::Command("Create Task".into(), "add-task"),
        Entry::Action("Open File in Obsidian".into(), json!({"verb": "open"})),
        Entry::Action("Extension Settings".into(), json!({"verb": "settings"})),
        Entry::Action("Remove This Item".into(), json!({"verb": "hide"})),
    ];
    let tasks = match tasks {
        Ok(tasks) => tasks,
        Err(reason) => return Menu { title: "⚠️ Tasks".into(), tooltip, entries: [Entry::Label(reason)].into_iter().chain(end).collect() },
    };
    let longest = ui::text(preferences, "maxMenubarDescriptionLength").trim().parse().ok().filter(|length| *length > 0).unwrap_or(30usize).min(150);
    let Some(first) = tasks.iter().min_by_key(|task| task.order()) else {
        return Menu { title: "No Tasks".into(), tooltip, entries: end.into_iter().skip(1).collect() };
    };
    let counted = preferences["menubarTaskCount"] == true;
    let mut title = if counted { tasks.len().to_string() } else { shared::clip(first.title(), longest) };
    if let Some(due) = first.due.filter(|_| !counted && preferences["showDueDate"] == true) {
        title.push_str(&format!(" • {}", day(due)));
    }
    if preferences["showIcon"] == true {
        title = format!("{} {title}", if counted { "☑️" } else { marker(first) });
    }
    let act = |verb: &str, task: &Task| json!({"verb": verb, "task": task.place()});
    let mut entries = vec![Entry::Action(format!("Mark as Done: {}", shared::clip(first.title(), longest)), act("done", first)), Entry::Separator];
    for task in tasks.iter().take(IN_MENU) {
        let priorities = PRIORITIES
            .iter()
            .map(|(name, title, marker)| Entry::Action(format!("{marker} {title}"), json!({"verb": "priority", "task": task.place(), "priority": name})))
            .collect();
        entries.push(Entry::Submenu(format!("{} {}", marker(task), shared::clip(task.title(), longest)), vec![
            Entry::Action("Mark as Done".into(), act("done", task)),
            Entry::Submenu("Set Priority".into(), priorities),
            Entry::Action("Edit Task".into(), act("edit", task)),
            Entry::Action("Delete Task".into(), act("delete", task)),
        ]));
    }
    if tasks.len() > IN_MENU {
        entries.push(Entry::Command(format!("{} More…", tasks.len() - IN_MENU), "list-tasks"));
    }
    entries.extend(end);
    Menu { title, tooltip, entries }
}

pub async fn menu(preferences: &Value) -> Menu {
    menu_of(load(preferences).await, preferences)
}

pub async fn clicked(ctx: &ExtensionContext, preferences: &Value, data: &Value) -> CoreResult {
    let place = data["task"].clone();
    match ui::text(data, "verb") {
        "done" => mark_done(preferences, place).await?,
        "priority" => {
            let priority = PRIORITIES.iter().position(|(name, _, _)| data["priority"] == *name);
            change(preferences, place, move |mut task| {
                task.priority = priority;
                Ok(Some(task))
            })
            .await?;
        }
        "delete" => {
            delete(ctx, preferences, place).await?;
        }
        "edit" => {
            // The app limits what one command can hand to another.
            let context = if ui::text(&place, "raw").len() < 12_000 { json!({"task": place}) } else { json!({}) };
            ctx.host("host.window.launchCommand", json!({"commandName": "edit-task", "launchContext": context})).await?;
        }
        "open" => open_in_obsidian(ctx, preferences).await?,
        "settings" => return shared::open_settings(ctx).await,
        _ => {}
    }
    Ok(json!(true))
}

// ---- Lists ----

fn facts(task: &Task, path: &str) -> Vec<Value> {
    let date = |date: Option<NaiveDate>| date.map(day).unwrap_or_default();
    let priority = task.priority.and_then(|priority| PRIORITIES.get(priority)).map(|(_, title, marker)| format!("{marker} {title}")).unwrap_or_default();
    let mut rows = shared::labels(shared::ASIDE, &[
        ("Status", "Open".into()),
        ("Priority", priority),
        ("Due Date", date(task.due)),
        ("Scheduled Date", date(task.scheduled)),
        ("Start Date", date(task.begins)),
        ("Recurrence", task.repeat.clone()),
    ]);
    rows.extend(shared::tags(shared::ASIDE, "Tags", &task.tags()));
    rows.extend(shared::labels(shared::ASIDE, &[("File", path.to_owned()), ("Line", (task.line + 1).to_string())]));
    rows
}

async fn draw_list(command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let (title, hint) = match command {
        "edit-task" => ("Edit Task", "Search tasks to edit"),
        "mark-done" => ("Mark Task Done", "Search tasks to mark as done"),
        _ => ("Obsidian Tasks", "Search tasks"),
    };
    let tasks = match load(preferences).await {
        Ok(tasks) => tasks,
        Err(reason) => return Ok(shared::failed(state, "Your tasks could not be loaded", &reason)),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let text = query(state);
    let found: Vec<&Task> = tasks.iter().filter(|task| shared::matches(&text, &[&task.text, &task.repeat])).collect();
    if found.is_empty() {
        let (title, text) = if tasks.is_empty() { ("No open tasks", "All tasks in your file are done.") } else { ("No tasks found", "Try another word.") };
        return Ok(shared::notice(state, view, title, text, &[refresh], None));
    }
    let shown = usize::try_from(shared::wanted(state)).unwrap_or(1).saturating_mul(IN_LIST);
    let path = file(preferences)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let listing = command == "list-tasks";
    let mut rows = vec![];
    for task in found.iter().take(shown) {
        let mut actions = vec![];
        if command != "edit-task" {
            actions.push(view.action("Mark as Done", "done", task.place()));
        }
        if command != "mark-done" {
            actions.push(view.action("Edit Task", "push", json!({"task": task.place()})));
        }
        if listing {
            actions.push(view.action("Delete Task", "delete", task.place()));
        }
        if command != "edit-task" {
            actions.push(view.action("Open in Obsidian", "obsidian", Value::Null));
        }
        actions.push(view.action("Copy Task Description", "copy", task.text.as_str()));
        actions.push(refresh.clone());
        // The panel beside the list has these facts already, and leaves little room for them.
        let accessories = if listing { vec![] } else { vec![task.due.map(|due| format!("📅 {}", day(due))).unwrap_or_default()] };
        let mut row = shared::row(&format!("{}-{}", task.line, task.raw.len()), &shared::clip(task.title(), 100), "", marker(task), &accessories, &actions);
        if listing {
            let markdown = if shared::checked(payload, "showDescriptionInDetails") { ui::escape_markdown(&task.text) } else { String::new() };
            shared::aside(&mut row, &markdown, facts(task, &name));
        }
        rows.push(row);
    }
    let section = ui::section(&shared::count(found.len(), "task"), rows);
    let root = ui::node("List", json!({"isShowingDetail": listing, "searchBarPlaceholder": hint, "pagination": {"hasMore": found.len() > shown}}), vec![section]);
    Ok(shared::finish(state, view, title, root))
}

// ---- The form ----

const DATES: [(&str, &str); 3] = [("dueDate", "📅 Due Date"), ("scheduledDate", "⏳ Scheduled Date"), ("startDate", "🛫 Start Date")];

/// The app keeps what was typed in a field as long as the field has the same id. A cleared or new
/// form therefore gets new ids.
fn id(name: &str, round: i64) -> String {
    if round == 0 { name.to_owned() } else { format!("{name}-{round}") }
}

fn round(screen: &Value) -> i64 {
    shared::int(&screen["round"]).unwrap_or_default()
}

/// What is in the form, under the plain names.
fn entries(payload: &Value, round: i64) -> Value {
    let mut out = json!({"completed": payload["formValues"][id("completed", round)] == true});
    for name in ["description", "priority", "recurrence", "tags"].into_iter().chain(DATES.map(|(name, _)| name)) {
        out[name] = json!(entered(payload, &id(name, round)));
    }
    out
}

fn entries_of(task: &Task) -> Value {
    let date = |date: Option<NaiveDate>| date.map(|date| date.to_string()).unwrap_or_default();
    json!({
        "description": task.text, "priority": task.priority.and_then(|p| PRIORITIES.get(p)).map_or(NONE, |(name, _, _)| name),
        "dueDate": date(task.due), "scheduledDate": date(task.scheduled), "startDate": date(task.begins),
        "recurrence": task.repeat, "tags": task.tags().join(", "), "completed": task.completed,
    })
}

/// Puts what was entered into a task. Markers typed in the description count when their own field
/// is empty.
fn apply(mut task: Task, entries: &Value, today: NaiveDate) -> Result<Task, String> {
    let text = |name| ui::text(entries, name).trim();
    let mut typed = Task::default();
    typed.describe(&ui::clean_line(text("description"), 8000));
    if typed.text.is_empty() {
        return Err("Enter a description of the task".into());
    }
    let date = |name: &'static str, title: &str, typed: Option<NaiveDate>| match text(name) {
        "" => Ok(typed),
        raw => when(raw, today).map(Some).ok_or_else(|| format!("Enter the {title} like {today}")),
    };
    task.due = date("dueDate", "due date", typed.due)?;
    task.scheduled = date("scheduledDate", "scheduled date", typed.scheduled)?;
    task.begins = date("startDate", "start date", typed.begins)?;
    task.priority = PRIORITIES.iter().position(|(name, _, _)| *name == text("priority")).or(typed.priority);
    let repeat = text("recurrence").trim_start_matches('🔁').trim();
    if !repeat.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | ',' | '!')) {
        return Err("Write the recurrence in English, for example “every week on Monday”".into());
    }
    task.repeat = if repeat.is_empty() { typed.repeat } else { repeat.to_owned() };
    let (before, wanted) = (task.tags(), typed_tags(text("tags")));
    task.text = typed.text;
    for tag in before.iter().filter(|tag| !wanted.contains(tag)) {
        remove_tag(&mut task.text, tag);
    }
    let added: Vec<String> = wanted.into_iter().filter(|tag| !before.contains(tag)).collect();
    add_tags(&mut task.text, &added);
    if !typed.block.is_empty() {
        task.block = typed.block;
    }
    if entries["completed"] == true && !task.completed {
        task.finish(today);
    } else if entries["completed"] != true {
        task.completed = false;
        task.done = None;
    }
    Ok(task)
}

fn draw_form(state: &mut Value, screen: &Value) -> Value {
    let task = screen["task"].is_object().then(|| Task::parse(ui::text(&screen["task"], "raw"), 0).unwrap_or_default());
    let values = if screen["entries"].is_object() { screen["entries"].clone() } else { entries_of(&task.clone().unwrap_or_default()) };
    let value = |name| ui::text(&values, name);
    let round = round(screen);
    let id = |name| id(name, round);
    let mut priorities = vec![(NONE, "No Priority".to_owned())];
    priorities.extend(PRIORITIES.iter().map(|(name, title, marker)| (*name, format!("{marker} {title}"))));
    let priorities: Vec<(&str, &str)> = priorities.iter().map(|(name, title)| (*name, title.as_str())).collect();
    let mut fields = vec![
        field("TextField", &id("description"), "Description", value("description"), "What has to be done"),
        shared::choice(&id("priority"), "Priority", value("priority"), &priorities),
    ];
    fields.extend(DATES.map(|(name, title)| field("DatePicker", &id(name), title, value(name), "2026-03-05 or tomorrow")));
    fields.push(field("TextField", &id("recurrence"), "🔁 Recurrence", value("recurrence"), "every day, every week on Monday"));
    fields.push(field("TextField", &id("tags"), "Tags", value("tags"), "work, home"));
    let mut view = ui::View::default();
    let (title, submit) = if task.is_some() {
        fields.push(ui::node("Form.Checkbox", json!({"id": id("completed"), "title": "Completed", "label": "Mark as completed", "defaultValue": values["completed"] == true}), vec![]));
        ("Edit Task", view.submit("Update Task", "update", screen["task"].clone()))
    } else {
        fields.push(shared::remark("Note", "The task is added at the end of your tasks file."));
        ("Add Task", view.submit("Add Task", "add", Value::Null))
    };
    let clear = view.submit("Clear Dates", "clear-dates", Value::Null);
    shared::finish(state, view, title, shared::form(&[submit, clear], fields))
}

async fn quick_add(payload: &Value) -> CoreResult {
    let argument = |name| ui::text(&payload["argumentValues"], name).trim();
    let mut task = Task { start: "- ".into(), ..Task::default() };
    task.describe(&ui::clean_line(argument("description"), 8000));
    if task.text.is_empty() {
        return Err("Enter what you want to be reminded of".into());
    }
    let date = argument("date");
    if !date.is_empty() {
        task.due = Some(when(date, today()).ok_or("That date was not understood. Use a date like 2026-03-05, tomorrow or next Friday.")?);
    }
    add_tags(&mut task.text, &typed_tags(argument("tags")));
    add(&payload["preferences"], task).await?;
    Ok(sdk::no_view("Task added"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "quick-add-task" {
        return if op == "extension:run-command" { quick_add(payload).await } else { Ok(sdk::unchanged()) };
    }
    let preferences = &payload["preferences"];
    let root = if command == "add-task" { json!({"new": true}) } else { json!({"q": ""}) };
    let mut said = "";
    match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { .. } => {
            let task = &payload["launchContext"]["task"];
            if op == "extension:run-command" && command == "edit-task" && task["raw"].is_string() {
                push(state, json!({"task": task}));
            }
        }
        Step::Verb(verb, data) => match verb.as_str() {
            "done" => {
                mark_done(preferences, data).await?;
                said = "Task done";
            }
            "delete" => {
                if !delete(ctx, preferences, data).await? {
                    return Ok(sdk::unchanged());
                }
                said = "Task deleted";
            }
            "obsidian" => {
                open_in_obsidian(ctx, preferences).await?;
                return Ok(sdk::unchanged());
            }
            "clear-dates" => {
                let round = round(&top(state));
                let mut entries = entries(payload, round);
                for (name, _) in DATES {
                    entries[name] = json!("");
                }
                change_top(state, &json!({"entries": entries, "round": round + 1}));
            }
            "add" => {
                let round = round(&top(state));
                let new = Task { start: "- ".into(), ..Task::default() };
                add(preferences, apply(new, &entries(payload, round), today())?).await?;
                change_top(state, &json!({"entries": null, "round": round + 1}));
                said = "Task added";
            }
            "update" => {
                let entries = entries(payload, round(&top(state)));
                change(preferences, data, move |task| apply(task, &entries, today()).map(Some)).await?;
                pop(state);
                said = "Task updated";
            }
            _ => {}
        },
    }
    let screen = top(state);
    let reply = if screen["new"] == true || screen["task"].is_object() { draw_form(state, &screen) } else { draw_list(command, payload, state).await? };
    Ok(if said.is_empty() { reply } else { shared::say(reply, said) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    #[test]
    fn a_line_is_read_and_written_without_loss() {
        let raw = "\t* [ ] Оплатить счёт #дом ➕ 2024-01-01 🆔 abc ⏫ 🔁 every month on the 1st 🛫 2026-01-01 ⏳ 2026-01-02 📅 2026-01-03 ^block-1";
        let task = Task::parse(raw, 3).unwrap();
        assert_eq!(task.text, "Оплатить счёт #дом ➕ 2024-01-01 🆔 abc");
        assert_eq!((task.priority, task.repeat.as_str(), task.due, task.tags()), (Some(1), "every month on the 1st", Some(date("2026-01-03")), vec!["дом".into()]));
        assert_eq!(task.format(), raw);
        let mut done = task.clone();
        done.finish(date("2026-02-03"));
        assert_eq!(done.format(), raw.replace("[ ]", "[x]").replace(" ^block-1", " ✅ 2026-02-03 ^block-1"));
        // Other order, variation selectors and markers in the middle.
        let odd = Task::parse("- [X] a 🗓️2026-01-03 b 🔽️ c ✅ 2026-01-05", 0).unwrap();
        assert_eq!((odd.completed, odd.text.as_str(), odd.priority, odd.done), (true, "a b c", Some(3), Some(date("2026-01-05"))));
        for kept in ["- [ ] bad 📅 2026-13-45", "- [ ] two 📅 2026-01-02 📅 2026-01-01", "- [ ] "] {
            assert!(Task::parse(kept, 0).unwrap().text != "x", "{kept}");
        }
        assert_eq!(Task::parse("- [ ] bad 📅 2026-13-45", 0).unwrap().format(), "- [ ] bad 📅 2026-13-45");
        assert!(Task::parse("- [-] cancelled", 0).is_none() && Task::parse("text", 0).is_none() && Task::parse("- [ ]", 0).is_none());
    }

    #[test]
    fn tasks_in_properties_and_code_are_left_out() {
        let text = "\u{feff}---\r\ntitle: x\r\n- [ ] no\r\n---\r\n- [ ] one\r\n```\r\n- [ ] code\r\n```\r\n1. [ ] no\r\n  - [ ] two";
        let found: Vec<(usize, String)> = tasks(text).into_iter().map(|task| (task.line, task.text)).collect();
        assert_eq!(found, [(4, "one".into()), (9, "two".into())]);
        assert_eq!(tasks("---\n- [ ] not properties").len(), 1);
        assert!(tasks("").is_empty());
    }

    #[test]
    fn only_the_chosen_line_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Задачи.md");
        let text = "# T\r\n- [ ] a\r\n- [ ] b\r\n- [ ] a\r\nend";
        std::fs::write(&path, text).unwrap();
        let done = |mut task: Task| {
            task.finish(date("2026-01-01"));
            Ok(Some(task))
        };
        change_line(&path, &json!({"line": 3, "raw": "- [ ] a"}), done).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# T\r\n- [ ] a\r\n- [ ] b\r\n- [x] a ✅ 2026-01-01\r\nend");
        // The line moved, but there is only one like it.
        change_line(&path, &json!({"line": 0, "raw": "- [ ] b"}), |_| Ok(None)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# T\r\n- [ ] a\r\n- [x] a ✅ 2026-01-01\r\nend");
        std::fs::write(&path, text).unwrap();
        for gone in [json!({"line": 2, "raw": "- [ ] a"}), json!({"line": 1, "raw": "- [ ] z"}), json!(null)] {
            assert!(change_line(&path, &gone, |_| Ok(None)).unwrap_err().contains("changed"));
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        append(&path, &Task { start: "- ".into(), text: "new".into(), ..Task::default() }).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{text}\r\n- [ ] new\r\n"));
        std::fs::write(&path, [0xff, 0xfe, 0]).unwrap();
        assert!(append(&path, &Task::default()).unwrap_err().contains("UTF-8"));
        assert_eq!(std::fs::read(&path).unwrap(), [0xff, 0xfe, 0]);
        // Nothing else stays in the folder.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_new_file_gets_a_title() {
        let dir = tempfile::tempdir().unwrap();
        let task = Task { start: "- ".into(), text: "first".into(), ..Task::default() };
        append(&dir.path().join("My Tasks.md"), &task).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("My Tasks.md")).unwrap(), "# My Tasks\n\n- [ ] first\n");
        assert!(append(&dir.path().join("no/file.md"), &task).unwrap_err().contains("folder"));
        assert!(!dir.path().join("no").exists());
    }

    #[test]
    fn dates_are_understood_as_people_write_them() {
        // A Wednesday.
        let today = date("2026-03-04");
        for (raw, expected) in [
            ("2026-12-25", "2026-12-25"), ("2026-12-25T10:00:00Z", "2026-12-25"), ("Today", "2026-03-04"), ("tomorrow", "2026-03-05"), ("day after tomorrow", "2026-03-06"),
            ("friday", "2026-03-06"), ("on Mon", "2026-03-09"), ("wednesday", "2026-03-11"), ("next friday", "2026-03-13"), ("next week", "2026-03-11"),
            ("next month", "2026-04-04"), ("in 3 days", "2026-03-07"), ("in two weeks", "2026-03-18"), ("a month from now", "2026-04-04"), ("Dec 25", "2026-12-25"),
            ("25 december", "2026-12-25"), ("March 1st", "2027-03-01"), ("1st of May 2028", "2028-05-01"), ("Feb 29", "2028-02-29"), ("Jan 5, 2030", "2030-01-05"),
            ("12/25", "2026-12-25"), ("1/2/27", "2027-01-02"), ("25.12.2026", "2026-12-25"), ("25.12.", "2026-12-25"), ("3 May", "2026-05-03"),
        ] {
            assert_eq!(when(raw, today), Some(date(expected)), "{raw}");
        }
        for bad in ["", "soon", "2026-02-30", "13/13", "Feb 30", "in 99999999999 days", "in 4000000000 years", "next", "завтра", "monkey", "32 may", "2026-12-25x", "1.2.3.4"] {
            assert_eq!(when(bad, today), None, "{bad}");
        }
    }

    #[test]
    fn a_form_changes_only_what_was_entered() {
        let today = date("2026-03-04");
        let task = Task::parse("  - [ ] Call #work Bob ⏫ 📅 2026-03-01 ^x", 5).unwrap();
        assert_eq!(apply(task.clone(), &entries_of(&task), today).unwrap(), task);
        let mut form = entries_of(&task);
        form["tags"] = json!("home, my list");
        form["dueDate"] = json!("");
        form["priority"] = json!(NONE);
        form["completed"] = json!(true);
        assert_eq!(apply(task.clone(), &form, today).unwrap().format(), "  - [x] Call Bob #home #my-list ✅ 2026-03-04 ^x");
        // A tag deleted from the text does not come back from the untouched field.
        let mut form = entries_of(&task);
        form["description"] = json!("Call Bob\n📅 2026-05-05 🔁 every day");
        assert_eq!(apply(task.clone(), &form, today).unwrap().format(), "  - [ ] Call Bob ⏫ 🔁 every day 📅 2026-03-01 ^x");
        for (name, value) in [("description", " "), ("dueDate", "someday"), ("recurrence", "каждый день")] {
            let mut form = entries_of(&task);
            form[name] = json!(value);
            assert!(apply(task.clone(), &form, today).is_err(), "{name}");
        }
    }

    #[test]
    fn settings_choose_and_order_the_tasks() {
        let text = "- [ ] a 🔽\n- [ ] b\n- [ ] c 🔺 📅 2026-03-04\n- [ ] d ⏳ 2026-03-05\n- [x] e";
        let names = |settings: Value| open_tasks(text, &settings, date("2026-03-04")).into_iter().map(|task| task.text).collect::<String>();
        assert_eq!(names(json!({})), "abcd");
        assert_eq!(names(json!({"sortByPriority": true})), "cabd");
        assert_eq!(names(json!({"showOnlyCurrent": true})), "c");
    }

    #[test]
    fn the_menu_stays_within_the_limits_of_the_app() {
        fn size(entries: &[Entry]) -> usize {
            entries.iter().map(|entry| 1 + if let Entry::Submenu(_, inner) = entry { size(inner) } else { 0 }).sum()
        }
        let text: String = (0..500).map(|n| format!("- [ ] {n} {}\n", "ж".repeat(300))).collect();
        let settings = json!({"maxMenubarDescriptionLength": "10", "showIcon": true});
        let menu = menu_of(Ok(tasks(&text)), &settings);
        assert!(size(&menu.entries) <= 128, "{}", size(&menu.entries));
        assert_eq!(menu.title, format!("⚪ 0 {}…", "ж".repeat(8)));
        let counted = menu_of(Ok(tasks(&text)), &json!({"menubarTaskCount": true, "maxMenubarDescriptionLength": "x"}));
        assert_eq!(counted.title, "500");
        let due = menu_of(Ok(tasks("- [ ] a\n- [ ] b 📅 2026-03-05")), &json!({"showDueDate": true}));
        assert_eq!(due.title, "b • Mar 5, 2026");
        assert_eq!(menu_of(Ok(vec![]), &json!({})).title, "No Tasks");
        assert!(menu_of(Err("x".into()), &json!({})).entries.len() == 6);
        assert_eq!([pause(&json!({"refreshIntervalInMinutes": "5"})), pause(&json!({})), pause(&json!({"refreshIntervalInMinutes": "0"}))], [5, 1, 1]);
    }
}
