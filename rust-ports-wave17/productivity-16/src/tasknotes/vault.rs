//! Obsidian vaults, the settings of the TaskNotes plugin in them, and its tasks: notes whose
//! properties have a certain tag or value.
//!
//! Nothing outside a vault is written. A note is written to a new file that is then renamed, and
//! a change of status touches only the lines of the properties that change.
use crate::{dates, kit::{self, array, text, Fault}};
use chrono::{DateTime, Days, FixedOffset, NaiveDate, NaiveDateTime, Timelike};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::{collections::HashMap, fs, io::{Read, Write}, ops::Range, path::{Component, Path, PathBuf}};

const MOST_NOTES: usize = 100_000;
const MOST_FOLDERS_DEEP: usize = 40;
/// Properties stand at the start of a note.
const HEAD: u64 = 64 * 1024;
const LARGEST_NOTE: u64 = 16 * 1024 * 1024;

/// What the extension settings say. The part behind `multiple` counts only for vaults without TaskNotes settings.
#[derive(Clone)]
pub struct Setup {
    folder: PathBuf,
    pub multiple: bool,
    tasks_folder: String,
    title_in_name: bool,
    format: String,
    tag: String,
    property: (String, String),
    pub open: String,
    pub done: String,
}

pub struct Vault {
    pub name: String,
    pub path: PathBuf,
    pub settings: Settings,
}

pub struct Settings {
    tasks_folder: String,
    by_property: bool,
    tag: String,
    property: (String, String),
    title_in_name: bool,
    format: String,
    template: String,
    status: String,
    priority: String,
    completed: Vec<String>,
    pub scheduled_first: bool,
    fields: Value,
    defaults: Value,
}

/// A task to be written.
#[derive(Default)]
pub struct New {
    pub title: String,
    pub details: String,
    pub status: String,
    pub priority: String,
    pub due: Option<NaiveDate>,
    pub scheduled: Option<NaiveDate>,
    pub contexts: Vec<String>,
    pub projects: Vec<String>,
    pub tags: Vec<String>,
}

fn trouble(what: &str) -> Fault {
    Fault::titled("The Vault Could Not Be Used", what)
}

/// A word, number or yes/no as text; empty for anything else.
fn word(value: &Value) -> String {
    match value {
        Value::Bool(yes) => yes.to_string(),
        other => kit::id(other).trim().to_owned(),
    }
}

fn words(value: &Value) -> Vec<String> {
    let all = match value {
        Value::Array(all) => all.iter().map(word).collect(),
        Value::String(one) => vec![one.trim().to_owned()],
        _ => vec![],
    };
    all.into_iter().filter(|one| !one.is_empty()).collect()
}

/// Parts of a text that commas separate.
pub fn parts(raw: &str) -> Vec<String> {
    raw.split(',').map(|part| part.trim().to_owned()).filter(|part| !part.is_empty()).collect()
}

fn without(sign: char, raw: &str) -> String {
    raw.strip_prefix(sign).unwrap_or(raw).trim().to_owned()
}

fn or(first: String, second: &str) -> String {
    if first.is_empty() { second.to_owned() } else { first }
}

impl Setup {
    pub fn new(payload: &Value) -> Result<Self, Fault> {
        let folder = kit::pref(payload, "vaultPath");
        if folder.is_empty() {
            return Err(Fault::setup("Vault Needed", "Choose the folder of your Obsidian vault in the extension settings."));
        }
        let folder = match folder.strip_prefix('~') {
            Some(rest) => dirs::home_dir().unwrap_or_default().join(rest.trim_start_matches(['/', '\\'])),
            None => PathBuf::from(&folder),
        };
        if !folder.is_absolute() || !folder.is_dir() {
            return Err(Fault::setup("Vault Not Found", format!("There is no folder at {}. Choose your vault in the extension settings.", kit::line(&folder.to_string_lossy()))));
        }
        let pref = |name: &str| kit::pref(payload, name);
        Ok(Self {
            folder,
            multiple: pref("vaultMode") == "multiple",
            tasks_folder: pref("tasksFolder").trim_matches('/').to_owned(),
            title_in_name: payload["preferences"]["storeTitleInFilename"] != false,
            format: or(pref("filenameFormat"), "title"),
            tag: or(without('#', &pref("taskTag")), "task"),
            property: (pref("taskPropertyName"), pref("taskPropertyValue")),
            open: or(pref("openStatus"), "open"),
            done: or(pref("doneStatus"), "done"),
        })
    }

    /// The settings of the plugin in this vault, or those of the extension.
    fn settings(&self, vault: &Path) -> Settings {
        let read = || {
            let mut raw = vec![];
            fs::File::open(vault.join(".obsidian/plugins/tasknotes/data.json")).ok()?.take(LARGEST_NOTE).read_to_end(&mut raw).ok()?;
            serde_json::from_slice::<Value>(&raw).ok().filter(Value::is_object)
        };
        let Some(saved) = read() else {
            return Settings {
                tasks_folder: self.tasks_folder.clone(),
                by_property: !self.property.0.is_empty() && !self.property.1.is_empty(),
                tag: self.tag.clone(),
                property: self.property.clone(),
                title_in_name: self.title_in_name,
                format: self.format.clone(),
                template: "{title}".into(),
                status: self.open.clone(),
                priority: String::new(),
                completed: vec![self.done.clone()],
                scheduled_first: true,
                fields: json!({}),
                defaults: json!({}),
            };
        };
        let said = |name: &str| word(&saved[name]);
        let completed: Vec<String> = array(&saved["customStatuses"]).iter().filter(|status| status["isCompleted"] == true).map(|status| word(&status["value"])).filter(|value| !value.is_empty()).collect();
        Settings {
            tasks_folder: or(said("tasksFolder"), &self.tasks_folder),
            by_property: saved["taskIdentificationMethod"] == "property",
            tag: without('#', &or(said("taskTag"), &self.tag)),
            property: (or(said("taskPropertyName"), &self.property.0), or(said("taskPropertyValue"), &self.property.1)),
            title_in_name: saved["storeTitleInFilename"].as_bool().unwrap_or(self.title_in_name),
            format: Some(said("taskFilenameFormat")).filter(|format| matches!(format.as_str(), "title" | "zettel" | "timestamp" | "custom")).unwrap_or_else(|| self.format.clone()),
            template: or(said("customFilenameTemplate"), "{title}"),
            status: or(said("defaultTaskStatus"), &self.open),
            priority: said("defaultTaskPriority"),
            completed: if completed.is_empty() { vec![self.done.clone()] } else { completed },
            scheduled_first: saved["nlpDefaultToScheduled"] != false,
            fields: saved["fieldMapping"].clone(),
            defaults: saved["taskCreationDefaults"].clone(),
        }
    }

    fn vault(&self, path: PathBuf) -> Vault {
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
        Vault { name, settings: self.settings(&path), path }
    }

    /// Every vault, in the order of their names.
    pub fn vaults(&self) -> Result<Vec<Vault>, Fault> {
        if !self.multiple {
            return Ok(vec![self.vault(self.folder.clone())]);
        }
        let entries = fs::read_dir(&self.folder).map_err(|_| trouble("The folder with the vaults could not be read."))?;
        let folders = entries.flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()) && !entry.file_name().to_string_lossy().starts_with('.'));
        let mut vaults: Vec<Vault> = folders.map(|entry| self.vault(entry.path())).collect();
        if vaults.is_empty() {
            return Err(Fault::setup("No Vaults Found", "The settings say that the folder holds several vaults, but it has no folders in it. Choose another folder or another vault mode."));
        }
        vaults.sort_by_key(|vault| vault.name.to_lowercase());
        Ok(vaults)
    }

    /// The vault with this name; without a name the only one.
    pub fn named(&self, name: &str) -> Result<Vault, Fault> {
        let vaults = self.vaults()?;
        if self.multiple && name.is_empty() {
            return Err(Fault::titled("No Vault Chosen", "Choose a default vault with the command Switch Default Vault first."));
        }
        let fits = |vault: &Vault| !self.multiple || vault.name.to_lowercase() == name.trim().to_lowercase();
        vaults.into_iter().find(fits).ok_or_else(|| Fault::titled("Vault Not Found", format!("There is no vault “{}” in the folder of the settings any more.", kit::line(name))))
    }
}

impl Settings {
    /// The name of a property in this vault.
    fn field<'a>(&'a self, key: &'a str) -> &'a str {
        self.fields[key].as_str().filter(|name| !name.trim().is_empty()).unwrap_or(key)
    }

    fn is_task(&self, properties: &Value) -> bool {
        if !self.by_property {
            return words(&properties["tags"]).iter().any(|tag| without('#', tag) == self.tag);
        }
        let (name, value) = &self.property;
        !name.is_empty() && !value.is_empty() && word(&properties[name.as_str()]).to_lowercase() == value.to_lowercase()
    }

    /// The day a new task gets when none was given.
    fn default_day(&self, key: &str, today: NaiveDate) -> Option<String> {
        let ahead = match word(&self.defaults[key]).as_str() {
            "" | "none" => return None,
            "today" => 0,
            "tomorrow" => 1,
            "nextWeek" => 7,
            other => return Some(other.to_owned()),
        };
        today.checked_add_days(Days::new(ahead)).map(|day| day.to_string())
    }
}

/// Where the properties stand in a note, without the lines around them.
fn front(raw: &str) -> Option<Range<usize>> {
    let start = if raw.starts_with("---\n") { 4 } else if raw.starts_with("---\r\n") { 5 } else { return None };
    let mut at = start;
    for line in raw[start..].split_inclusive('\n') {
        if line.trim_end() == "---" {
            return (at > start).then_some(start..at);
        }
        at += line.len();
    }
    None
}

fn properties(front: &str) -> Option<Value> {
    let read: serde_yaml::Value = serde_yaml::from_str(front).ok()?;
    match serde_json::to_value(read).ok()? {
        Value::Null => Some(json!({})),
        found => found.is_object().then_some(found),
    }
}

/// A text as YAML on one line.
fn scalar(raw: &str) -> String {
    let plain = serde_yaml::to_string(raw).unwrap_or_default().trim_end().to_owned();
    if plain.is_empty() || plain.contains('\n') { Value::from(raw).to_string() } else { plain }
}

/// Puts `value` behind a property, or takes the property away. All other lines stay as they are.
fn put(front: &str, key: &str, value: Option<&str>) -> String {
    let named = |line: &&str| {
        let rest = [key.to_owned(), format!("\"{key}\""), format!("'{key}'")].iter().find_map(|name| line.strip_prefix(name.as_str())?.trim_start().strip_prefix(':'));
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    };
    let lines: Vec<&str> = front.split_inclusive('\n').collect();
    let (start, mut end) = lines.iter().position(named).map_or((lines.len(), lines.len()), |at| (at, at + 1));
    // The value goes on in indented lines and in list items.
    for (at, line) in lines.iter().enumerate().skip(end) {
        if line.starts_with([' ', '\t', '-']) && !line.trim().is_empty() {
            end = at + 1;
        } else if !line.trim().is_empty() {
            break;
        }
    }
    let break_ = if front.ends_with("\r\n") { "\r\n" } else { "\n" };
    let new = value.map(|value| format!("{}: {}{break_}", scalar(key), scalar(value))).unwrap_or_default();
    [&lines[..start].concat(), &new, &lines[end..].concat()].map(String::as_str).concat()
}

/// The folders of `file` below a vault, without any way out of it.
fn below(file: &str) -> Option<PathBuf> {
    let path = Path::new(file);
    let good = !file.trim().is_empty() && path.components().all(|part| matches!(part, Component::Normal(name) if !(cfg!(windows) && name.to_string_lossy().contains(':'))));
    good.then(|| path.to_owned())
}

fn is_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|about| about.is_file())
}

fn head(path: &Path) -> Option<String> {
    let mut raw = vec![];
    fs::File::open(path).ok()?.take(HEAD).read_to_end(&mut raw).ok()?;
    Some(String::from_utf8_lossy(&raw).into_owned())
}

/// The moment of a day or a time in a property.
pub fn when(raw: &str) -> Option<NaiveDateTime> {
    if let Ok(day) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return day.and_hms_opt(0, 0, 0);
    }
    let formats = ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%d %H:%M"];
    kit::moment(raw).map(|at| at.naive_local()).or_else(|| formats.iter().find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok()))
}

pub fn sort_key(task: &Value, day: &str) -> (NaiveDateTime, String) {
    (when(day).unwrap_or(NaiveDateTime::MAX), text(task, "title").to_lowercase())
}

impl Vault {
    /// The place of `file` in this vault. A link that leads out of the vault is refused.
    pub fn place(&self, file: &str) -> Result<PathBuf, Fault> {
        let outside = || trouble("This place is not inside the vault.");
        let path = self.path.join(below(file).ok_or_else(outside)?);
        let real = |path: &Path| fs::canonicalize(path).ok();
        let nearest = path.ancestors().find_map(real).ok_or_else(outside)?;
        let vault = real(&self.path).ok_or_else(|| trouble("The folder of the vault is not there any more."))?;
        if nearest.starts_with(vault) { Ok(path) } else { Err(outside()) }
    }

    /// A note that is there now.
    pub fn note(&self, file: &str) -> Result<PathBuf, Fault> {
        let path = self.place(file)?;
        if is_file(&path) && file.to_lowercase().ends_with(".md") { Ok(path) } else { Err(trouble("This note is not there any more. Refresh the list.")) }
    }

    /// `path` inside the vault, written with slashes on every system.
    fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.path).unwrap_or(path).components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
    }

    /// Every note. Links are not followed and hidden folders are left out.
    fn notes(&self) -> Result<Vec<PathBuf>, Fault> {
        let (mut folders, mut found) = (vec![(self.path.clone(), 0)], vec![]);
        while let Some((folder, depth)) = folders.pop() {
            let entries = match fs::read_dir(&folder) {
                Ok(entries) => entries,
                Err(_) if depth > 0 => continue,
                Err(_) => return Err(trouble("The folder of the vault could not be read.")),
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                let Ok(kind) = entry.file_type() else { continue };
                if name.starts_with('.') {
                    continue;
                }
                if kind.is_dir() && depth < MOST_FOLDERS_DEEP {
                    folders.push((entry.path(), depth + 1));
                } else if kind.is_file() && name.ends_with(".md") {
                    found.push(entry.path());
                }
            }
            if found.len() > MOST_NOTES {
                return Err(Fault::setup("Too Many Notes", format!("The folder of the settings holds more than {MOST_NOTES} notes. Choose the folder of one vault.")));
            }
        }
        Ok(found)
    }

    /// What the lists show of a task; `None` for any other note.
    fn task(&self, path: &Path) -> Option<Value> {
        let raw = head(path)?;
        let properties = properties(&raw[front(&raw)?])?;
        let settings = &self.settings;
        if !settings.is_task(&properties) {
            return None;
        }
        let get = |key: &str| &properties[settings.field(key)];
        let file = self.relative(path);
        let bare = file[..file.len().saturating_sub(3)].to_owned();
        let status = or(word(get("status")), &settings.status);
        Some(json!({
            "title": kit::line(&or(word(get("title")), bare.rsplit('/').next().unwrap_or_default())),
            "status": kit::line(&status),
            "done": settings.completed.contains(&status),
            "priority": kit::line(&word(get("priority"))),
            "contexts": words(get("contexts")).iter().map(|context| kit::line(&without('@', context))).collect::<Vec<_>>(),
            "due": kit::line(&word(get("due"))),
            "scheduled": kit::line(&word(get("scheduled"))),
            "file": file, "bare": bare, "vault": self.name,
        }))
    }

    pub fn tasks(&self) -> Result<Vec<Value>, Fault> {
        Ok(self.notes()?.iter().filter_map(|path| self.task(path)).collect())
    }

    /// Gives a task the status for done or open, with the dates that belong to it.
    pub fn finish(&self, file: &str, done: bool, now: DateTime<FixedOffset>) -> Result<(), Fault> {
        let path = self.note(file)?;
        let settings = &self.settings;
        let unread = || trouble("This note could not be read.");
        if fs::metadata(&path).map_err(|_| unread())?.len() > LARGEST_NOTE {
            return Err(unread());
        }
        let raw = fs::read_to_string(&path).map_err(|_| unread())?;
        let place = front(&raw).ok_or_else(|| trouble("This note is not a task any more. Refresh the list."))?;
        let mut lines = raw[place.clone()].to_owned();
        let mut wanted = properties(&lines).filter(|properties| settings.is_task(properties)).ok_or_else(|| trouble("This note is not a task any more. Refresh the list."))?;
        let status = if done { settings.completed.first() } else { None }.unwrap_or(&settings.status);
        let day = now.format("%Y-%m-%d").to_string();
        let changes = [("status", Some(status.clone())), ("dateModified", Some(stamp(&now))), ("completedDate", settings.completed.contains(status).then_some(day))];
        for (key, value) in changes {
            let name = settings.field(key);
            lines = put(&lines, name, value.as_deref());
            if let Some(fields) = wanted.as_object_mut() {
                match value {
                    Some(value) => drop(fields.insert(name.to_owned(), json!(value))),
                    None => drop(fields.remove(name)),
                }
            }
        }
        // Only what was meant to change may have changed.
        if properties(&lines).as_ref() != Some(&wanted) {
            return Err(Fault::titled("Could Not Update the Task", "The properties of this note are written in a way that Tezbar cannot change safely. Change the status in Obsidian."));
        }
        let new = [&raw[..place.start], &lines, &raw[place.end..]].concat();
        written(&path, &new, false)?.persist(&path).map_err(|_| trouble("The note could not be saved. It is unchanged."))?;
        Ok(())
    }

    /// Writes a new note and returns it as `task` does.
    pub fn create(&self, new: &New, now: DateTime<FixedOffset>) -> Result<Value, Fault> {
        let (settings, today) = (&self.settings, now.date_naive());
        let title = tezbar_port_kit::ui::clean_line(&new.title, 8000);
        let list = |given: &[String], key: &str| if given.is_empty() { parts(&word(&settings.defaults[key])) } else { given.to_vec() };
        let contexts: Vec<String> = list(&new.contexts, "defaultContexts").iter().map(|context| without('@', context)).filter(|context| !context.is_empty()).collect();
        let projects = self.links(&list(&new.projects, "defaultProjects"));
        let mut tags: Vec<String> = if settings.by_property { vec![] } else { vec![settings.tag.clone()] };
        for tag in list(&new.tags, "defaultTags").iter().map(|tag| without('#', tag)) {
            if !tag.is_empty() && !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        let priority = or(new.priority.clone(), &settings.priority);
        let status = or(new.status.clone(), &settings.status);
        let stem = settings.stem(&title, &status, &priority, [&contexts, &projects, &tags], &now);
        let mut fields = serde_yaml::Mapping::new();
        let mut add = |name: &str, value: serde_yaml::Value| drop(fields.insert(name.into(), value));
        add(settings.field("status"), status.clone().into());
        add(settings.field("dateCreated"), stamp(&now).into());
        add(settings.field("dateModified"), stamp(&now).into());
        // A name of a file cannot hold every title.
        if !settings.title_in_name || stem != title {
            add(settings.field("title"), title.clone().into());
        }
        let (name, value) = &settings.property;
        if settings.by_property && !name.is_empty() && !value.is_empty() {
            add(name, value.to_lowercase().parse::<bool>().map_or_else(|_| value.clone().into(), Into::into));
        }
        let many = |all: Vec<String>| (!all.is_empty()).then(|| all.into());
        let one = |one: String| (!one.is_empty()).then(|| one.into());
        let day = |day: Option<NaiveDate>, key: &str| day.map(|day| day.to_string()).or_else(|| settings.default_day(key, today)).map(Into::into);
        let estimate = settings.defaults["defaultTimeEstimate"].as_f64().filter(|minutes| *minutes > 0.0);
        let again = match word(&settings.defaults["defaultRecurrence"]).as_str() {
            "none" => String::new(),
            rule @ ("daily" | "weekly" | "monthly" | "yearly") => format!("FREQ={}", rule.to_uppercase()),
            rule => rule.to_owned(),
        };
        let others: [(&str, Option<serde_yaml::Value>); 8] = [
            ("tags", many(tags)),
            (settings.field("priority"), one(priority)),
            (settings.field("due"), day(new.due, "defaultDueDate")),
            (settings.field("scheduled"), day(new.scheduled, "defaultScheduledDate")),
            (settings.field("contexts"), many(contexts)),
            (settings.field("projects"), many(projects)),
            (settings.field("timeEstimate"), estimate.and_then(|_| serde_yaml::to_value(&settings.defaults["defaultTimeEstimate"]).ok())),
            (settings.field("recurrence"), one(again)),
        ];
        for (name, value) in others {
            if let Some(value) = value {
                add(name, value);
            }
        }
        let front = serde_yaml::to_string(&fields).map_err(|_| trouble("The properties of the task could not be written."))?;
        let details = new.details.trim();
        let content = format!("---\n{}\n---\n{details}{}", front.trim_end(), if details.is_empty() { "" } else { "\n" });
        let path = self.write_new(&stem, &content)?;
        self.task(&path).ok_or_else(|| Fault::titled("Check the TaskNotes Settings", format!("The note {} was written, but the settings of TaskNotes in this vault do not make it a task.", self.relative(&path))))
    }

    /// Writes `content` under a name that is still free.
    fn write_new(&self, stem: &str, content: &str) -> Result<PathBuf, Fault> {
        let folder = if self.settings.tasks_folder.trim_matches('/').is_empty() { self.path.clone() } else { self.place(self.settings.tasks_folder.trim_matches('/'))? };
        let unsaved = || trouble("The task could not be saved in the folder for tasks.");
        fs::create_dir_all(&folder).map_err(|_| unsaved())?;
        let mut file = written(&folder.join("new"), content, true)?;
        for number in 1..10_000 {
            let path = folder.join(if number == 1 { format!("{stem}.md") } else { format!("{stem}-{number}.md") });
            if fs::symlink_metadata(&path).is_ok() {
                continue;
            }
            match file.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => file = error.file,
                // Some drives can only rename. The name was free a moment ago.
                Err(error) => return error.file.persist(&path).map(|_| path).map_err(|_| unsaved()),
            }
        }
        Err(unsaved())
    }

    /// Projects as links. One that names exactly one note leads to that note.
    fn links(&self, projects: &[String]) -> Vec<String> {
        let linked = |project: &str| (project.len() > 4 && project.starts_with("[[") && project.ends_with("]]")) || label(project).is_some();
        // Without the names of the notes the link holds the name as it was typed.
        let notes: Vec<String> = if projects.iter().all(|project| linked(project)) { vec![] } else { self.notes().unwrap_or_default().iter().map(|path| self.relative(path)).collect() };
        let link = |project: &String| {
            if linked(project) {
                return project.clone();
            }
            let name = project.to_lowercase();
            let bare = |note: &str| note[..note.len().saturating_sub(3)].to_owned();
            let fits = |note: &&String| {
                let note = bare(note).to_lowercase();
                note == name || note.rsplit('/').next() == Some(name.as_str())
            };
            let mut found = notes.iter().filter(fits);
            match (found.next(), found.next()) {
                (Some(note), None) => format!("[[{}]]", bare(note)),
                _ => format!("[[{project}]]"),
            }
        };
        projects.iter().map(link).collect()
    }
}

/// A new file next to `path` with this content. It has no name of its own yet.
fn written(path: &Path, content: &str, new: bool) -> Result<tempfile::NamedTempFile, Fault> {
    let unsaved = |_| trouble("The note could not be saved. Check that the vault can be written to.");
    let mut builder = tempfile::Builder::new();
    builder.prefix(".tezbar-").suffix(".tmp");
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        // Usual rights for a new note, those of the old one for a change.
        if new { fs::Permissions::from_mode(0o666) } else { fs::metadata(path).map_err(unsaved)?.permissions() }
    };
    #[cfg(unix)]
    builder.permissions(mode.clone());
    let mut file = builder.tempfile_in(path.parent().unwrap_or(path)).map_err(unsaved)?;
    #[cfg(unix)]
    if !new {
        file.as_file().set_permissions(mode).map_err(unsaved)?;
    }
    #[cfg(not(unix))]
    let _ = new;
    file.write_all(content.as_bytes()).and_then(|()| file.as_file().sync_all()).map_err(unsaved)?;
    Ok(file)
}

fn stamp(now: &DateTime<FixedOffset>) -> String {
    now.format("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string()
}

/// The text of a link such as `[text](place)`.
fn label(raw: &str) -> Option<&str> {
    let (label, place) = raw.strip_prefix('[')?.split_once("](")?;
    (!label.contains(']') && place.len() > 1 && place.find(')') == Some(place.len() - 1)).then_some(label)
}

fn project_name(link: &str) -> &str {
    if let Some(inner) = link.strip_prefix("[[").and_then(|link| link.strip_suffix("]]")) {
        return inner.rsplit('|').next().unwrap_or(inner);
    }
    label(link).filter(|label| !label.is_empty()).unwrap_or(link)
}

/// A title as the name of a file on every system.
fn file_name(raw: &str) -> String {
    let good: String = raw.chars().filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '#' | '[' | ']') && (c.is_whitespace() || !c.is_control())).collect();
    let line = good.split_whitespace().collect::<Vec<_>>().join(" ");
    let ends = |c: char| c == '.' || c.is_whitespace();
    let mut bytes = 0;
    let short: String = line
        .trim_matches(ends)
        .chars()
        .take(180)
        .take_while(|c| {
            bytes += c.len_utf8();
            bytes <= 240
        })
        .collect();
    let name = short.trim_end_matches(ends);
    let taken = ["con", "prn", "aux", "nul"].contains(&name.to_lowercase().as_str());
    if name.is_empty() { "Untitled task".into() } else if taken { format!("{name}_") } else { name.to_owned() }
}

fn zettel(now: &DateTime<FixedOffset>) -> String {
    let (mut seconds, mut digits) = (now.num_seconds_from_midnight(), vec![]);
    loop {
        digits.extend(char::from_digit(seconds % 36, 36));
        seconds /= 36;
        if seconds == 0 {
            break;
        }
    }
    format!("{}{}", now.format("%y%m%d"), digits.iter().rev().collect::<String>())
}

impl Settings {
    fn stem(&self, title: &str, status: &str, priority: &str, [contexts, projects, tags]: [&Vec<String>; 3], now: &DateTime<FixedOffset>) -> String {
        if self.title_in_name || !matches!(self.format.as_str(), "zettel" | "timestamp" | "custom") {
            return file_name(title);
        }
        let at = |format: &str| now.format(format).to_string();
        if self.format == "zettel" {
            return zettel(now);
        }
        if self.format == "timestamp" {
            return at("%Y-%m-%d-%H%M%S");
        }
        let all = |names: &[String]| names.iter().map(|name| file_name(name)).collect::<Vec<_>>();
        let contexts = all(contexts);
        let projects = all(&projects.iter().map(|project| project_name(project).to_owned()).collect::<Vec<_>>());
        let first = |names: &[String]| names.first().cloned().unwrap_or_default();
        let values = HashMap::from([
            ("title", file_name(title)),
            ("date", at("%Y-%m-%d")),
            ("time", at("%H%M%S")),
            ("priority", or(priority.to_owned(), "normal")),
            ("status", or(status.to_owned(), "open")),
            ("timestamp", at("%Y-%m-%d-%H%M%S")),
            ("dateTime", at("%Y-%m-%d-%H%M")),
            ("year", at("%Y")),
            ("month", at("%m")),
            ("day", at("%d")),
            ("context", first(&contexts)),
            ("contexts", contexts.join("/")),
            ("project", first(&projects)),
            ("projects", projects.join("/")),
            ("tags", all(tags).join(", ")),
            ("hashtags", all(tags).iter().map(|tag| format!("#{tag}")).collect::<Vec<_>>().join(" ")),
            ("zettel", zettel(now)),
        ]);
        let filled = Regex::new(r"\{\{([^{}]+)\}\}|\{([^{}]+)\}").map(|gap| {
            gap.replace_all(&self.template, |found: &regex::Captures| {
                let name = found.get(1).or(found.get(2)).map_or("", |name| name.as_str());
                values.get(name).cloned().unwrap_or_default()
            })
            .into_owned()
        });
        let filled = filled.unwrap_or_default();
        file_name(if filled.trim().is_empty() { title } else { &filled })
    }
}

/// `today` as the lists need it.
pub fn today() -> NaiveDate {
    dates::now().date()
}

/// Counts the rows of every section, in the order in which the sections appear.
pub fn sections(rows: &[Value]) -> Value {
    let mut counts: Vec<(String, u64)> = vec![];
    for row in rows {
        let name = text(row, "section");
        match counts.last_mut() {
            Some((last, count)) if last == name => *count += 1,
            _ => counts.push((name.to_owned(), 1)),
        }
    }
    Value::Object(counts.into_iter().map(|(name, count)| (name, json!(count))).collect::<Map<_, _>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339("2026-03-04T12:30:05.250+05:00").unwrap()
    }

    fn vault(settings: Option<Value>) -> (tempfile::TempDir, Vault) {
        let folder = tempfile::tempdir().unwrap();
        if let Some(settings) = settings {
            fs::create_dir_all(folder.path().join(".obsidian/plugins/tasknotes")).unwrap();
            fs::write(folder.path().join(".obsidian/plugins/tasknotes/data.json"), settings.to_string()).unwrap();
        }
        let setup = Setup::new(&json!({"preferences": {"vaultPath": folder.path(), "tasksFolder": "/TaskNotes/Tasks/", "taskTag": "#task"}})).ok().unwrap();
        let vault = setup.named("").ok().unwrap();
        (folder, vault)
    }

    fn new(title: &str) -> New {
        New { title: title.into(), ..New::default() }
    }

    fn read(vault: &Vault, task: &Value) -> String {
        fs::read_to_string(vault.path.join(text(task, "file"))).unwrap()
    }

    #[test]
    fn a_new_task_has_the_properties_of_tasknotes() {
        let (_folder, vault) = vault(None);
        fs::create_dir_all(vault.path.join("Work")).unwrap();
        fs::write(vault.path.join("Work/Client Launch.md"), "x").unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 3, 6);
        let task = New { details: " Заметка 🙂 ".into(), priority: "high".into(), due: day, contexts: vec!["@office".into()], projects: vec!["client launch".into(), "[[A|B]]".into()], tags: vec!["#admin".into(), "task".into()], ..new("Позвонить") };
        let task = vault.create(&task, now()).ok().unwrap();
        assert_eq!(text(&task, "file"), "TaskNotes/Tasks/Позвонить.md");
        let raw = read(&vault, &task);
        assert!(raw.starts_with("---\nstatus: open\ndateCreated: 2026-03-04T12:30:05.250+05:00\ndateModified: 2026-03-04T12:30:05.250+05:00\ntags:\n"), "{raw}");
        assert!(raw.ends_with("---\nЗаметка 🙂\n"), "{raw}");
        let fields = properties(&raw[front(&raw).unwrap()]).unwrap();
        assert_eq!((&fields["tags"], &fields["priority"], &fields["due"]), (&json!(["task", "admin"]), &json!("high"), &json!("2026-03-06")));
        assert_eq!((&fields["contexts"], &fields["projects"]), (&json!(["office"]), &json!(["[[Work/Client Launch]]", "[[A|B]]"])));
        assert!(fields["title"].is_null() && fields["scheduled"].is_null());
        assert_eq!(text(&vault.create(&new("Позвонить"), now()).ok().unwrap(), "file"), "TaskNotes/Tasks/Позвонить-2.md");
        assert_eq!(vault.tasks().ok().unwrap().len(), 2);
    }

    #[test]
    fn the_settings_of_the_plugin_count() {
        let (_folder, vault) = vault(Some(json!({
            "tasksFolder": "T", "taskIdentificationMethod": "property", "taskPropertyName": "isTask", "taskPropertyValue": "TRUE",
            "storeTitleInFilename": false, "taskFilenameFormat": "custom", "customFilenameTemplate": "{{date}} {title} {nothing}{{context}}",
            "defaultTaskStatus": "todo", "defaultTaskPriority": "low", "fieldMapping": {"status": "state", "due": 5},
            "customStatuses": [{"value": "todo"}, {"value": "finished", "isCompleted": true}, 7],
            "taskCreationDefaults": {"defaultContexts": "home, @x", "defaultDueDate": "tomorrow", "defaultTimeEstimate": 25, "defaultRecurrence": "daily"}
        })));
        let task = vault.create(&new("a{date}: b?"), now()).ok().unwrap();
        assert_eq!(text(&task, "file"), "T/2026-03-04 a{date} b home.md");
        assert_eq!((text(&task, "title"), text(&task, "status"), text(&task, "due")), ("a{date}: b?", "todo", "2026-03-05"));
        let raw = read(&vault, &task);
        for line in ["state: todo\n", "isTask: true\n", "priority: low\n", "timeEstimate: 25\n", "recurrence: FREQ=DAILY\n"] {
            assert!(raw.contains(line), "{line}{raw}");
        }
        assert!(vault.finish(text(&task, "file"), true, now()).is_ok());
        assert_eq!(vault.tasks().ok().unwrap()[0]["done"], true);
        assert!(read(&vault, &task).contains("state: finished\n"));
    }

    #[test]
    fn a_change_of_status_keeps_the_rest_of_the_note() {
        let (_folder, vault) = vault(None);
        let raw = "---\r\n# mine\r\nstatus:   open\r\ntags: [task,  b]\r\ncompletedDate:\r\n  - 2020-01-01\r\n\r\nempty:\r\nodd: 'x'\r\n---\r\nstatus: open\r\n\r\n---\r\ntext  \r\n";
        fs::write(vault.path.join("a.md"), raw).unwrap();
        assert!(vault.finish("a.md", true, now()).is_ok());
        let done = "---\r\n# mine\r\nstatus: done\r\ntags: [task,  b]\r\ncompletedDate: 2026-03-04\r\n\r\nempty:\r\nodd: 'x'\r\ndateModified: 2026-03-04T12:30:05.250+05:00\r\n---\r\nstatus: open\r\n\r\n---\r\ntext  \r\n";
        assert_eq!(fs::read_to_string(vault.path.join("a.md")).unwrap(), done);
        assert!(vault.finish("a.md", false, now()).is_ok());
        assert_eq!(fs::read_to_string(vault.path.join("a.md")).unwrap(), done.replace("completedDate: 2026-03-04\r\n", "").replace("status: done", "status: open"));
        assert_eq!(fs::read_dir(&vault.path).unwrap().count(), 1);
    }

    #[test]
    fn notes_written_in_another_way_are_left_alone() {
        let (_folder, vault) = vault(None);
        let raw = "---\n{status: open, tags: [task]}\n---\n";
        fs::write(vault.path.join("a.md"), raw).unwrap();
        fs::write(vault.path.join("b.md"), "---\ntags: other\n---\n").unwrap();
        assert!(vault.finish("a.md", true, now()).is_err() && vault.finish("b.md", true, now()).is_err());
        assert_eq!(fs::read_to_string(vault.path.join("a.md")).unwrap(), raw);
        for (at, raw) in ["", "---", "---\n---\n", "---\nstatus: open", "---\n: : :\n---\n", "---\n- task\n---\n", "\u{feff}---"].iter().enumerate() {
            fs::write(vault.path.join(format!("c{at}.md")), raw).unwrap();
        }
        fs::write(vault.path.join("d.md"), [0x2d, 0x2d, 0x2d, 0x0a, 0xff, 0xfe]).unwrap();
        assert_eq!(vault.tasks().ok().unwrap().len(), 1);
    }

    #[test]
    fn nothing_leads_out_of_the_vault() {
        let (_folder, vault) = vault(Some(json!({"tasksFolder": "../out"})));
        assert!(vault.create(&new("a"), now()).is_err());
        for bad in ["", "..", "../a.md", "a/../../b.md", "/srv/a.md"] {
            assert!(vault.note(bad).is_err(), "{bad}");
        }
        #[cfg(unix)]
        {
            let away = tempfile::tempdir().unwrap();
            fs::write(away.path().join("a.md"), "---\ntags: task\n---\n").unwrap();
            std::os::unix::fs::symlink(away.path(), vault.path.join("link")).unwrap();
            assert!(vault.note("link/a.md").is_err() && vault.place("link/new/b").is_err());
            assert!(vault.tasks().ok().unwrap().is_empty());
        }
    }

    #[test]
    fn names_of_files() {
        assert_eq!([file_name(" ..a/b: c?\n\t d#[x]. "), file_name("🙂"), file_name("..."), file_name("Con")], ["ab c dx", "🙂", "Untitled task", "Con_"]);
        assert_eq!((file_name(&"a".repeat(500)).len(), file_name(&"я".repeat(500)).chars().count()), (180, 120));
        assert_eq!(zettel(&now()), "260304yq5");
        assert_eq!([project_name("[[a/b|c]]"), project_name("[t](x)"), project_name("plain"), project_name("[[a]]")], ["c", "t", "plain", "a"]);
    }

    #[test]
    fn moments_of_properties() {
        assert!(when("2026-03-04") < when("2026-03-04T10:00") && when("2026-03-04 10:00") < when("2026-03-05"));
        assert_eq!([when(""), when("soon"), when("2026-13-01")], [None; 3]);
        assert_eq!(sections(&[json!({"section": "A"}), json!({"section": "A"}), json!({"section": "B"})]), json!({"A": 2, "B": 1}));
    }
}
