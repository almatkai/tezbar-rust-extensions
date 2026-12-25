//! Gemini CLI: the sessions that the command-line program keeps in `~/.gemini`.
//!
//! `projects.json` names a folder for each project, and `tmp/<folder>/chats` holds its sessions:
//! one JSON document each from older versions, one record per line from newer ones.
use crate::{files, shared};
use serde::{
    de::{IgnoredAny, MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer,
};
use serde_json::{json, Value};
use shared::Step;
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "choices";
/// A session file is read only up to this size.
const LIMIT: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
struct Project {
    id: String,
    path: String,
}

impl Project {
    fn name(&self) -> String {
        let last = self.path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default();
        shared::line(if last.is_empty() { &self.path } else { last })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Session {
    id: String,
    title: String,
    updated: String,
    messages: usize,
}

#[derive(Clone)]
struct Found {
    project: Project,
    file: PathBuf,
    session: Session,
}

// ---- Reading ----

/// The start of a message. The rest is skipped while reading, so long sessions need little memory.
#[derive(Clone, Default)]
struct Opening(String);

impl Opening {
    fn add(&mut self, text: &str) {
        let room = 400usize.saturating_sub(self.0.chars().count());
        self.0.extend(text.chars().take(room));
    }
}

impl<'de> Deserialize<'de> for Opening {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Reader;
        impl<'de> Visitor<'de> for Reader {
            type Value = Opening;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("the content of a message")
            }

            fn visit_str<E>(self, text: &str) -> Result<Opening, E> {
                let mut opening = Opening::default();
                opening.add(text);
                Ok(opening)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut parts: A) -> Result<Opening, A::Error> {
                let mut opening = Opening::default();
                while let Some(part) = parts.next_element::<Opening>()? {
                    opening.add(&part.0);
                }
                Ok(opening)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Opening, A::Error> {
                let mut opening = Opening::default();
                while let Some(name) = fields.next_key::<String>()? {
                    if name == "text" {
                        opening = fields.next_value()?;
                    } else {
                        fields.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(opening)
            }

            fn visit_unit<E>(self) -> Result<Opening, E> {
                Ok(Opening::default())
            }

            fn visit_bool<E>(self, _: bool) -> Result<Opening, E> {
                Ok(Opening::default())
            }

            fn visit_i64<E>(self, _: i64) -> Result<Opening, E> {
                Ok(Opening::default())
            }

            fn visit_u64<E>(self, _: u64) -> Result<Opening, E> {
                Ok(Opening::default())
            }

            fn visit_f64<E>(self, _: f64) -> Result<Opening, E> {
                Ok(Opening::default())
            }
        }
        from.deserialize_any(Reader)
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct Message {
    id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    content: Opening,
}

/// A whole session in the older format, and also any one line of the newer format.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Record {
    session_id: Option<String>,
    last_updated: Option<String>,
    start_time: Option<String>,
    /// `subagent` for work that the program started by itself.
    kind: Option<String>,
    messages: Option<Vec<Message>>,
    id: Option<String>,
    #[serde(rename = "type")]
    of: Option<String>,
    timestamp: Option<String>,
    content: Opening,
    #[serde(rename = "$set")]
    set: Option<Box<Record>>,
    #[serde(rename = "$rewindTo")]
    rewind: Option<String>,
    #[serde(rename = "$patch")]
    patch: Option<Patch>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Patch {
    remove_ids: Vec<String>,
}

#[derive(Default)]
struct Conversation {
    id: Option<String>,
    updated: Option<String>,
    helper: bool,
    messages: Vec<Message>,
}

impl Conversation {
    fn apply(&mut self, record: Record) {
        if let Some(set) = record.set {
            return self.apply(*set);
        }
        if let Some(target) = record.rewind {
            let at = self.messages.iter().position(|message| message.id.as_ref() == Some(&target)).unwrap_or(0);
            return self.messages.truncate(at);
        }
        if let Some(patch) = record.patch {
            return self.messages.retain(|message| message.id.as_ref().is_none_or(|id| !patch.remove_ids.contains(id)));
        }
        self.helper |= record.kind.as_deref() == Some("subagent");
        self.id = record.session_id.or(self.id.take());
        self.updated = record.last_updated.or(record.timestamp).or(self.updated.take()).or(record.start_time);
        if let Some(messages) = record.messages {
            self.messages = messages;
        }
        if record.id.is_some() && record.of.is_some() {
            let message = Message { id: record.id, kind: record.of, content: record.content };
            match self.messages.iter_mut().find(|known| known.id == message.id) {
                Some(known) => *known = message,
                None => self.messages.push(message),
            }
        }
    }

    fn finish(self, fallback: &str) -> Option<Session> {
        if self.helper {
            return None;
        }
        let of = |message: &&Message, kind: &str| message.kind.as_deref() == Some(kind);
        // Commands and notes that the program itself adds say nothing about the session.
        let plain = |text: &&str| !text.is_empty() && !text.starts_with(['/', '?']) && !text.starts_with("<session_context>") && !text.starts_with("<hook_context>");
        let title = self.messages.iter().filter(|m| of(m, "user")).map(|m| m.content.0.trim()).find(plain).map(shared::line);
        Some(Session {
            id: self.id.filter(|id| !id.trim().is_empty()).unwrap_or_else(|| fallback.to_owned()),
            title: title.filter(|title| !title.is_empty()).unwrap_or_else(|| "Empty Session".into()),
            updated: self.updated.unwrap_or_default(),
            messages: self.messages.iter().filter(|m| of(m, "user") || of(m, "gemini")).count(),
        })
    }
}

fn read(file: &Path) -> Option<Session> {
    let source = fs::File::open(file).ok()?;
    if source.metadata().ok()?.len() > LIMIT {
        return None;
    }
    let name = files::name(file);
    let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
    let fallback = stem.strip_prefix("session-").unwrap_or(stem);
    let (mut conversation, mut reader) = (Conversation::default(), BufReader::new(source));
    if name.ends_with(".jsonl") {
        let mut line = vec![];
        while reader.read_until(b'\n', &mut line).ok()? > 0 {
            // The last line may be half written while a session is running.
            if let Some(record) = line.starts_with(b"{").then(|| serde_json::from_slice(&line).ok()).flatten() {
                conversation.apply(record);
            }
            line.clear();
        }
    } else {
        // A list would be taken for a record with its fields in order.
        if !reader.fill_buf().ok()?.trim_ascii_start().starts_with(b"{") {
            return None;
        }
        conversation.apply(serde_json::from_reader(reader).ok()?);
    }
    conversation.finish(fallback)
}

/// Reads a file again only when it has changed.
fn remembered(file: &Path) -> Option<Session> {
    type Known = HashMap<PathBuf, (SystemTime, u64, Option<Session>)>;
    static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
    let about = file.metadata().ok()?;
    let (changed, size) = (about.modified().ok()?, about.len());
    if let Ok(known) = KNOWN.lock() {
        if let Some((at, length, session)) = known.as_ref().and_then(|known| known.get(file)) {
            if (*at, *length) == (changed, size) {
                return session.clone();
            }
        }
    }
    let session = read(file);
    if let Ok(mut known) = KNOWN.lock() {
        known.get_or_insert_default().insert(file.to_owned(), (changed, size, session.clone()));
    }
    session
}

/// The projects of `projects.json`. No file means that the program has not been used yet.
fn projects(base: &Path) -> Result<Vec<Project>, String> {
    let text = match fs::read(base.join("projects.json")) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(format!("The project list of Gemini CLI could not be read: {}", files::reason(&error))),
    };
    let known: Value = serde_json::from_slice(&text).map_err(|_| "The project list of Gemini CLI is damaged")?;
    let known = known["projects"].as_object().into_iter().flatten();
    let project = |(path, id): (&String, &Value)| {
        let id = id.as_str()?;
        // The name becomes part of a path, so it must be one plain folder name.
        let parts: Vec<Component> = Path::new(id).components().collect();
        matches!(parts[..], [Component::Normal(_)]).then(|| Project { id: id.into(), path: path.clone() })
    };
    Ok(known.filter_map(project).collect())
}

fn sessions(base: &Path, projects: &[Project]) -> Vec<Found> {
    let mut found = vec![];
    for project in projects {
        let folder = base.join("tmp").join(&project.id).join("chats");
        if !files::is_folder(&folder) {
            continue;
        }
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let file = entry.path();
            let wanted = file.extension().is_some_and(|ending| ending == "json" || ending == "jsonl");
            if !wanted || !files::is_file(&file) {
                continue;
            }
            if let Some(session) = remembered(&file) {
                found.push(Found { project: project.clone(), file, session });
            }
        }
    }
    found.sort_by_cached_key(|one| std::cmp::Reverse((shared::moment(&one.session.updated), one.file.clone())));
    found
}

// ---- Commands for a terminal ----

/// Text that a shell on macOS takes as one word.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The same for PowerShell, which also ends a text at typographic quotes.
fn quoted_for_powershell(text: &str) -> String {
    let doubled = text.chars().flat_map(|c| std::iter::repeat_n(c, if matches!(c, '\'' | '‘' | '’' | '‚' | '‛') { 2 } else { 1 }));
    format!("'{}'", doubled.collect::<String>())
}

fn resume(windows: bool, folder: &str, id: &str) -> String {
    if windows {
        let (folder, id) = (quoted_for_powershell(folder), quoted_for_powershell(id));
        format!("Set-Location -LiteralPath {folder}; if ($?) {{ gemini --resume {id} }}")
    } else {
        format!("cd {} && gemini --resume {}", quoted(folder), quoted(id))
    }
}

// ---- Screens ----

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match shared::step(ctx, op, payload, state, json!({"s": "sessions", "q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { .. } => return draw(ctx, state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    match verb.as_str() {
        "project" => {
            let choice = ui::bounded(shared::typed(payload, "value"), 1000);
            let saved = sdk::update_store(ctx, STORE, move |saved| {
                *saved = json!({"project": choice});
                Ok(())
            });
            saved.await.map_err(|_| "The choice could not be saved on this computer")?;
            draw(ctx, state).await
        }
        "code" => {
            let folder = data.as_str().unwrap_or_default();
            if !Path::new(folder).is_dir() {
                return Err(format!("Directory not found: {}", shared::line(folder)));
            }
            let app = shared::vs_code(ctx).await.ok_or("VS Code not found")?;
            shared::open_with(ctx, &app, folder).await?;
            Ok(ui::hud("Opened project in VS Code"))
        }
        "delete" => {
            let title = format!("Delete the session \"{}\"?", shared::clip(ui::text(&data, "title"), 80));
            let place = if cfg!(target_os = "macos") { "Trash" } else { "Recycle Bin" };
            let detail = format!("Its file is moved to the {place}.");
            if !shared::confirm(ctx, &title, &detail, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            let file = PathBuf::from(ui::text(&data, "file"));
            if files::is_file(&file) {
                files::trash(&file).await?;
            }
            Ok(shared::say(draw(ctx, state).await?, "Session deleted", true))
        }
        _ => draw(ctx, state).await,
    }
}

async fn draw(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    const TITLE: &str = "Gemini CLI Sessions";
    let Some(base) = files::home().map(|home| home.join(".gemini")) else {
        return Ok(shared::failed(state, TITLE, "The home folder was not found"));
    };
    let loaded = shared::blocking(move || {
        let projects = projects(&base)?;
        let sessions = sessions(&base, &projects);
        Ok((projects, sessions))
    });
    let (projects, sessions) = match loaded.await {
        Ok(loaded) => loaded,
        Err(reason) => return Ok(shared::failed(state, TITLE, &reason)),
    };
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let chosen = projects.iter().map(|project| project.id.as_str()).find(|id| Some(*id) == saved["project"].as_str()).unwrap_or("all");

    let mut view = View::default();
    let names: Vec<(String, String)> = projects.iter().map(|project| (project.id.clone(), project.name())).collect();
    let options = std::iter::once(("all", "All Projects")).chain(names.iter().map(|(id, name)| (id.as_str(), name.as_str())));
    let menu = view.dropdown("Filter by Project", chosen, "project", options);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let now = chrono::Utc::now();
    let mut rows = vec![];
    for Found { project, file, session } in sessions.iter().filter(|one| chosen == "all" || one.project.id == chosen) {
        let mut actions = vec![
            view.action("Copy Session ID", "copy", session.id.as_str()),
            view.action("Copy Resume Command", "copy", resume(cfg!(windows), &project.path, &session.id)),
            view.action("Copy Project Directory", "copy", project.path.as_str()),
            view.action("Open Project Directory", "code", project.path.as_str()),
        ];
        actions.push(view.action("Delete Session File", "delete", json!({"file": file, "title": session.title})));
        shared::danger(&mut view);
        actions.push(refresh.clone());
        let notes = [shared::count(session.messages, "message"), shared::ago(shared::moment(&session.updated), now)];
        rows.push(shared::row(&file.to_string_lossy(), &shared::clip(&session.title, 80), &project.name(), "Terminal", &notes, &actions));
    }
    if rows.is_empty() {
        let text = "Choose a different project, or start a session with Gemini CLI.";
        rows.push(ui::empty("List.EmptyView", "No Sessions Found", text, std::slice::from_ref(&refresh)));
    }
    let props = json!({"searchBarPlaceholder": "Search sessions...", "searchBarAccessory": menu, "actionIds": [refresh]});
    Ok(shared::finish(state, view, TITLE, ui::node("List", props, rows)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(name: &str, text: &str) -> Option<Session> {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(name);
        fs::write(&file, text).unwrap();
        read(&file)
    }

    #[test]
    fn older_sessions_are_one_document() {
        let text = json!({"sessionId": "id-1", "startTime": "2026-01-01T00:00:00Z", "lastUpdated": "2026-01-02T00:00:00Z", "messages": [
            {"type": "info", "content": "hello"},
            {"type": "user", "content": "/help"},
            {"type": "user", "content": [{"text": "Почини \"тест\"\n"}, {"inlineData": {"data": [1, 2.5, null, true]}}, {"text": "🚀"}]},
            {"type": "gemini", "content": "ok", "tokens": {"input": 1}},
            {"type": "gemini", "content": null},
        ]});
        let found = session("session-x.json", &text.to_string()).unwrap();
        assert_eq!(found, Session { id: "id-1".into(), title: "Почини \"тест\" 🚀".into(), updated: "2026-01-02T00:00:00Z".into(), messages: 4 });
        let empty = session("session-2026-abc.json", "{}").unwrap();
        assert_eq!((empty.id.as_str(), empty.title.as_str(), empty.messages), ("2026-abc", "Empty Session", 0));
        assert_eq!((session("a.json", "{\"mess"), session("a.json", "[]"), session("a.json", "")), (None, None, None));
        let long = json!({"messages": [{"type": "user", "content": "ж".repeat(100_000)}]});
        assert!(session("a.json", &long.to_string()).unwrap().title.len() <= 300);
    }

    #[test]
    fn newer_sessions_are_a_list_of_changes() {
        let lines = [
            json!({"sessionId": "s", "projectHash": "h", "startTime": "2026-01-01T00:00:00Z", "kind": "main"}),
            json!({"id": "1", "timestamp": "2026-01-01T00:01:00Z", "type": "user", "content": [{"text": "first"}]}),
            json!({"id": "2", "type": "gemini", "content": ""}),
            json!({"id": "2", "type": "gemini", "content": "answer"}),
            json!({"id": "3", "type": "user", "content": "undone"}),
            json!({"$rewindTo": "3"}),
            json!({"id": "4", "type": "user", "content": "removed"}),
            json!({"$patch": {"removeIds": ["4"]}}),
            json!({"$set": {"lastUpdated": "2026-01-03T00:00:00Z"}}),
        ];
        let text = lines.map(|line| line.to_string()).join("\n") + "\n{\"id\": \"5\", \"ty";
        let found = session("session-y.jsonl", &text).unwrap();
        assert_eq!(found, Session { id: "s".into(), title: "first".into(), updated: "2026-01-03T00:00:00Z".into(), messages: 2 });
        assert_eq!(session("b.jsonl", "{\"sessionId\": \"s\", \"kind\": \"subagent\"}"), None);
    }

    #[test]
    fn project_names_cannot_leave_the_folder() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(projects(folder.path()), Ok(vec![]));
        let known = json!({"projects": {"/work/app": "app", "/a": "../..", "/b": "", "/c": "/etc", "/d": 5, "/e": "x/y"}});
        fs::write(folder.path().join("projects.json"), known.to_string()).unwrap();
        let found = projects(folder.path()).unwrap();
        assert_eq!(found, [Project { id: "app".into(), path: "/work/app".into() }]);
        assert_eq!((found[0].name(), Project { id: "x".into(), path: "C:\\Код\\сайт".into() }.name()), ("app".into(), "сайт".into()));
        fs::write(folder.path().join("projects.json"), "{").unwrap();
        assert!(projects(folder.path()).is_err());
    }

    #[test]
    fn commands_are_safe_to_paste() {
        assert_eq!(resume(false, "/it's $(here)", "a'b"), "cd '/it'\\''s $(here)' && gemini --resume 'a'\\''b'");
        assert_eq!(resume(true, "C:\\it's ’x", "id"), "Set-Location -LiteralPath 'C:\\it''s ’’x'; if ($?) { gemini --resume 'id' }");
    }
}
