//! The skills folder: list, form, files and import from ZIP. Links are shown but never followed.
use super::{read_text, shown, zipped, Places, LIMIT, TRASH};
use crate::{files, shared};
use serde_json::{json, Value};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const FILE: &str = "SKILL.md";
const DEEPEST: usize = 24;
const MOST_FILES: usize = 5000;
/// Characters of one preview, and of all previews in one answer.
const PREVIEW: usize = 20_000;
const PREVIEWS: usize = 400_000;

#[derive(Debug)]
pub struct Skill {
    pub name: String,
    pub path: PathBuf,
    /// Whether it has a SKILL.md.
    pub file: bool,
    pub description: String,
    /// Whether the description comes from the settings at the start of SKILL.md.
    pub described: bool,
    pub count: usize,
}

/// The settings between the two `---` lines at the start, and the rest.
fn front(text: &str) -> (Value, &str) {
    let text = text.trim_start_matches('\u{feff}');
    let Some(rest) = text.strip_prefix("---").and_then(|rest| rest.trim_start_matches([' ', '\r']).strip_prefix('\n')) else {
        return (Value::Null, text);
    };
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            let settings = serde_yaml::from_str::<Value>(&rest[..at]).unwrap_or_default();
            return (settings, &rest[at + line.len()..]);
        }
        at += line.len();
    }
    (Value::Null, text)
}

/// The names in a folder without hidden ones, folders first.
fn entries(folder: &Path) -> std::io::Result<Vec<(PathBuf, String)>> {
    let named = |entry: std::io::Result<fs::DirEntry>| {
        let entry = entry.ok()?;
        Some((entry.path(), entry.file_name().into_string().ok()?))
    };
    let mut found: Vec<_> = fs::read_dir(folder)?.filter_map(named).filter(|(_, name)| !name.starts_with('.')).collect();
    found.sort_by_cached_key(|(path, name)| (!files::is_folder(path), name.to_lowercase(), name.clone()));
    Ok(found)
}

/// All skills, or nothing when there is no such folder.
pub fn list(folder: &Path) -> Result<Option<Vec<Skill>>, String> {
    if !folder.is_dir() {
        return Ok(None);
    }
    let found = entries(folder).map_err(|error| files::reason(&error))?;
    let skill = |(path, name): (PathBuf, String)| {
        let start = path.join(FILE);
        let mut bytes = vec![];
        let file = files::is_file(&start) && fs::File::open(&start).and_then(|file| file.take(LIMIT).read_to_end(&mut bytes)).is_ok();
        let text = String::from_utf8_lossy(&bytes);
        let (settings, body) = front(&text);
        let own = shared::show(&settings["description"]);
        let heading = || body.lines().find_map(|line| line.strip_prefix("# ")).map(shared::line).unwrap_or_default();
        let described = !own.is_empty();
        let count = walk(&path).iter().filter(|entry| entry.kind != Kind::Folder).count();
        Skill { name, file, description: if described { own } else { heading() }, described, count, path }
    };
    Ok(Some(found.into_iter().filter(|(path, _)| files::is_folder(path)).map(skill).collect()))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    File,
    Folder,
    Link,
}

#[derive(Debug)]
struct Entry {
    path: PathBuf,
    name: String,
    /// The path in the skill folder, with `/` on every system.
    inside: String,
    kind: Kind,
    depth: usize,
}

/// Everything in a skill folder, each folder followed by what is in it.
fn walk(folder: &Path) -> Vec<Entry> {
    fn add(folder: &Path, inside: &str, depth: usize, found: &mut Vec<Entry>) {
        for (path, name) in entries(folder).unwrap_or_default() {
            if found.len() >= MOST_FILES {
                return;
            }
            let kind = if files::is_folder(&path) { Kind::Folder } else if files::is_file(&path) { Kind::File } else { Kind::Link };
            let inside = if inside.is_empty() { name.clone() } else { format!("{inside}/{name}") };
            found.push(Entry { path: path.clone(), name, inside: inside.clone(), kind, depth });
            if kind == Kind::Folder && depth < DEEPEST {
                add(&path, &inside, depth + 1, found);
            }
        }
    }
    let mut found = vec![];
    add(folder, "", 0, &mut found);
    found
}

pub fn check_name(name: &str) -> Result<(), String> {
    let first = name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit());
    let rest = name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if first && rest && (2..=64).contains(&name.len()) {
        return Ok(());
    }
    Err("A skill name has 2 to 64 lowercase letters, digits, hyphens and underscores, and starts with a letter or a digit.".into())
}

/// Codex loads a skill only when SKILL.md starts with its name and a description.
fn check_text(name: &str, text: &str) -> Result<(), String> {
    let (settings, _) = front(text);
    if !settings.is_object() {
        return Err("SKILL.md must start with settings between two --- lines".into());
    }
    if shared::show(&settings["name"]) != name {
        return Err(format!("The name in SKILL.md must be the name of the skill: {name}"));
    }
    if shared::show(&settings["description"]).is_empty() {
        return Err("SKILL.md needs a description".into());
    }
    Ok(())
}

fn template(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        return String::new();
    }
    let word = |word: &str| {
        let mut letters = word.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>())
    };
    let title: Vec<String> = name.split(|c: char| "-_ ".contains(c)).filter_map(word).collect();
    let title = title.join(" ");
    format!("---\nname: {name}\ndescription: What this skill is for and when to use it.\nmetadata:\n  short-description: What this skill is for.\n---\n\n# {title}\n\nWrite the instructions for Codex here.\n")
}

/// Text from the form as it goes into SKILL.md. A template that was not touched gets the name
/// that was typed last.
fn content(name: &str, typed: &str) -> String {
    let (settings, _) = front(typed);
    let untouched = typed.trim().is_empty() || typed.trim_end() == template(&shared::show(&settings["name"])).trim_end();
    if untouched { template(name) } else { typed.to_owned() }
}

fn skill_folder(places: &Places, name: &str) -> Result<PathBuf, String> {
    let path = files::below(&places.skills, name).ok().filter(|path| files::is_folder(path));
    path.ok_or_else(|| format!("The skill {} no longer exists", shared::line(name)))
}

fn failed(error: &std::io::Error) -> String {
    format!("It could not be saved: {}", files::reason(error))
}

pub async fn act(ctx: &ExtensionContext, payload: &Value, places: &Places, state: &mut Value, (verb, data): (&str, &Value)) -> CoreResult {
    let name = data.as_str().unwrap_or_default();
    match verb {
        "create-folder" => {
            fs::create_dir_all(&places.skills).map_err(|error| format!("The folder could not be created: {}", files::reason(&error)))?;
            Ok(shared::say(draw(places, state, None).await?, "Skills folder created", true))
        }
        "copy-skill" => {
            let text = read_text(&skill_folder(places, name)?.join(FILE))?;
            ui::copy_text(ctx, &text, "SKILL.md copied").await
        }
        "copy-file" => ui::copy_text(ctx, &read_text(Path::new(name))?, "File copied to clipboard").await,
        "copy-content" => {
            let text = shared::typed(payload, "content");
            if text.trim().is_empty() {
                return Err("SKILL.md content is empty".into());
            }
            ui::copy_text(ctx, text, "SKILL.md copied").await
        }
        "delete" => {
            let folder = skill_folder(places, name)?;
            let count = walk(&folder).iter().filter(|entry| entry.kind != Kind::Folder).count();
            let detail = format!("The skill folder and its {} are moved to the {TRASH}.", shared::count(count, "file"));
            if !shared::confirm(ctx, &format!("Delete {}?", shared::line(name)), &detail, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            files::trash(&folder).await?;
            Ok(shared::say(draw(places, state, None).await?, "Skill deleted", true))
        }
        "delete-entry" => {
            let inside = ui::text(data, "inside");
            let path = files::below(&skill_folder(places, ui::text(data, "skill"))?, inside)?;
            let what = if files::is_folder(&path) { "The folder and everything in it are" } else { "The file is" };
            if !shared::confirm(ctx, &format!("Delete {}?", shared::line(inside)), &format!("{what} moved to the {TRASH}."), "Delete").await? {
                return Ok(sdk::unchanged());
            }
            files::trash(&path).await?;
            Ok(shared::say(draw(places, state, None).await?, "Entry deleted", true))
        }
        "typed-name" => {
            let (old, new) = (ui::text(&shared::top(state), "template").to_owned(), template(shared::typed(payload, "value")));
            shared::change_top(state, &json!({"template": new}));
            draw(places, state, Some((old, new))).await
        }
        "save-skill" => {
            let said = save_skill(payload, places, &shared::top(state))?;
            shared::pop(state);
            Ok(shared::say(draw(places, state, None).await?, said, true))
        }
        "save-entry" => {
            let said = save_entry(payload, places, &shared::top(state))?;
            shared::pop(state);
            Ok(shared::say(draw(places, state, None).await?, &said, true))
        }
        "chose-zip" => {
            let old = ui::text(&shared::top(state), "filled").to_owned();
            let path = shared::picked(payload, "value").unwrap_or_default();
            let new = stem(&path);
            shared::change_top(state, &json!({"zip": path, "filled": new}));
            draw(places, state, Some((old, new))).await
        }
        "import" => import(ctx, payload, places, state).await,
        _ => draw(places, state, None).await,
    }
}

fn stem(path: &str) -> String {
    Path::new(path).file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// Whether another skill has this name. Drives often do not tell upper and lower case apart.
fn used(places: &Places, name: &str, own: &str) -> bool {
    let known = entries(&places.skills).unwrap_or_default();
    files::taken(&places.skills.join(name)) && name != own || known.iter().any(|(_, known)| known.eq_ignore_ascii_case(name) && known != own)
}

fn save_skill(payload: &Value, places: &Places, screen: &Value) -> Result<&'static str, String> {
    let name = shared::entered(payload, "name");
    let typed = shared::typed(payload, "content");
    if name.is_empty() {
        return Err("Name is required".into());
    }
    check_name(&name)?;
    let old = ui::text(screen, "name");
    if used(places, &name, old) {
        return Err("A skill with that name already exists".into());
    }
    if screen["mode"] == "create" {
        let text = content(&name, typed);
        check_text(&name, &text)?;
        let folder = places.skills.join(&name);
        fs::create_dir_all(&places.skills).and_then(|()| fs::create_dir(&folder)).map_err(|error| failed(&error))?;
        files::create(&folder.join(FILE), text.as_bytes()).map_err(|error| failed(&error))?;
        return Ok("Skill created");
    }
    check_text(&name, typed)?;
    let folder = skill_folder(places, old)?;
    overwrite(&folder.join(FILE), typed, ui::text(screen, "mark"))?;
    if name != old {
        files::relocate(&folder, &places.skills.join(&name)).map_err(|error| format!("SKILL.md was saved, but the skill could not be renamed: {}", files::reason(&error)))?;
    }
    Ok("Skill updated")
}

/// Replaces a text file that still is as the form showed it. `mark` is that of an empty text when
/// there was none.
fn overwrite(path: &Path, text: &str, mark: &str) -> Result<(), String> {
    if path.is_symlink() {
        return Err("The file is a link, so it was not changed".into());
    }
    let old = if files::taken(path) { read_text(path)? } else { String::new() };
    if shared::mark(&old) != mark {
        return Err("Another program changed the file meanwhile. Go back and open it again.".into());
    }
    let text = text.replace("\r\n", "\n");
    let text = if old.contains("\r\n") { text.replace('\n', "\r\n") } else { text };
    files::write(path, text.as_bytes()).map_err(|error| failed(&error))
}

fn save_entry(payload: &Value, places: &Places, screen: &Value) -> Result<String, String> {
    let folder = skill_folder(places, ui::text(screen, "skill"))?;
    let typed = shared::entered(payload, "entryPath");
    if typed.is_empty() {
        return Err("Path is required".into());
    }
    let content = shared::typed(payload, "content");
    let make = |path: &Path| fs::create_dir_all(path).map_err(|error| failed(&error));
    if let Some(old) = screen["edit"].as_str() {
        let (from, to) = (files::below(&folder, old)?, files::below(&folder, &typed)?);
        if from != to && files::taken(&to) {
            return Err("Something with that name already exists".into());
        }
        overwrite(&from, content, ui::text(screen, "mark"))?;
        if from != to {
            make(to.parent().unwrap_or(&folder))?;
            files::relocate(&from, &to).map_err(|error| format!("The text was saved, but the file could not be renamed: {}", files::reason(&error)))?;
        }
        return Ok(format!("Updated {}", shared::line(&typed)));
    }
    let base = match ui::text(screen, "folder") {
        "" => folder,
        inside => files::below(&folder, inside)?,
    };
    let path = files::below(&base, &typed)?;
    if files::taken(&path) {
        return Err("Something with that name already exists".into());
    }
    if payload["formValues"]["entryType"] == "folder" {
        make(&path)?;
        return Ok("Folder created".into());
    }
    make(path.parent().unwrap_or(&base))?;
    files::create(&path, content.as_bytes()).map_err(|error| failed(&error))?;
    Ok("File created".into())
}

async fn import(ctx: &ExtensionContext, payload: &Value, places: &Places, state: &mut Value) -> CoreResult {
    let zip = PathBuf::from(shared::picked(payload, "zipFile").ok_or("ZIP file is required")?);
    let typed = shared::entered(payload, "skillName");
    let name = if typed.is_empty() { stem(&zip.to_string_lossy()) } else { typed };
    check_name(&name)?;
    let target = places.skills.join(&name);
    // Checked before the question, so that nobody is asked about a file that cannot be used.
    let mut opened = shared::blocking(move || zipped::open(&zip)).await?;
    let taken = files::taken(&target);
    if taken {
        let detail = format!("The skill folder that is there now is moved to the {TRASH}, and the one from the ZIP file takes its place.");
        if !shared::confirm(ctx, &format!("Overwrite {name}?"), &detail, "Overwrite").await? {
            return Ok(sdk::unchanged());
        }
    }
    let skills = places.skills.clone();
    let unpacked = shared::blocking(move || {
        fs::create_dir_all(&skills).map_err(|error| failed(&error))?;
        // Unpacked next to the other skills under a hidden name, and moved into place when complete.
        let folder = tempfile::Builder::new().prefix(".tezbar-").tempdir_in(&skills).map_err(|error| failed(&error))?;
        opened.extract(&folder.path().join("skill"))?;
        Ok(folder)
    });
    let unpacked = unpacked.await?;
    if taken {
        files::trash(&target).await?;
    }
    files::relocate(&unpacked.path().join("skill"), &target).map_err(|error| failed(&error))?;
    shared::pop(state);
    Ok(shared::say(draw(places, state, None).await?, &format!("Imported {name}"), true))
}

// ---- Screens ----

/// Draws the screen on top. `fill` is the text that a field shows now, and the one to put there.
async fn draw(places: &Places, state: &mut Value, fill: Option<(String, String)>) -> CoreResult {
    let screen = shared::top(state);
    let title = "Skills";
    Ok(match ui::text(&screen, "s") {
        "skill" => match draw_skill(state, places, &screen, fill) {
            Ok(view) => view,
            Err(reason) => shared::failed(state, title, &reason),
        },
        "files" => {
            let name = ui::text(&screen, "skill").to_owned();
            let query = ui::text(&screen, "q").to_owned();
            let loaded = skill_folder(places, &name).map(|folder| shared::blocking(move || Ok((previews(walk(&folder), &query), folder))));
            match loaded {
                Ok(loaded) => {
                    let (entries, folder) = loaded.await?;
                    draw_files(state, &name, &folder, &entries)
                }
                Err(reason) => shared::failed(state, title, &reason),
            }
        }
        "entry" => match draw_entry(state, places, &screen) {
            Ok(view) => view,
            Err(reason) => shared::failed(state, title, &reason),
        },
        "zip" => draw_zip(state, &screen, fill).await,
        _ => {
            let folder = places.skills.clone();
            match shared::blocking(move || list(&folder)).await {
                Ok(skills) => draw_skills(state, places, skills),
                Err(reason) => shared::failed(state, title, &format!("The skills folder could not be read: {reason}")),
            }
        }
    })
}

fn draw_skills(state: &mut Value, places: &Places, skills: Option<Vec<Skill>>) -> Value {
    let mut view = View::default();
    let doctor = view.action("Open Doctor", "doctor", Value::Null);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let Some(skills) = skills else {
        let create = view.action("Create Skills Folder", "create-folder", Value::Null);
        let text = format!("There is no {}. Create it to manage skills.", shown(&places.skills));
        return shared::notice(state, view, "Skills folder not found", &text, &[create, doctor, refresh]);
    };
    let create = view.action("Create Skill", "push", json!({"s": "skill", "mode": "create"}));
    let import = view.action("Import Skill from Zip", "push", json!({"s": "zip"}));
    let general = [create, import, doctor, refresh];
    if skills.is_empty() {
        return shared::notice(state, view, "No skills yet", "Create the first skill or import one.", &general);
    }
    let [create, import, doctor, refresh] = general.clone();
    let rows = skills.iter().map(|skill| {
        let name = skill.name.as_str();
        let mut actions = vec![view.action("Browse Files", "push", json!({"s": "files", "skill": name, "q": ""}))];
        shared::shortcut(&mut view, &["cmd"], "b");
        actions.extend([create.clone(), import.clone()]);
        actions.push(view.action("Add File or Folder", "push", json!({"s": "entry", "skill": name})));
        actions.push(view.action("Edit Metadata", "push", json!({"s": "skill", "mode": "edit", "name": name})));
        shared::shortcut(&mut view, &["cmd"], "e");
        if skill.file {
            actions.push(view.action("Copy Skill.md", "copy-skill", name));
            shared::shortcut(&mut view, &["cmd"], "c");
        }
        actions.push(view.action(shared::REVEAL, "reveal", skill.path.to_string_lossy().into_owned()));
        actions.push(view.action("Delete", "delete", name));
        shared::danger(&mut view);
        actions.extend([doctor.clone(), refresh.clone()]);
        let missing = if skill.file { "" } else { "Missing SKILL.md" };
        let notes = [missing.to_owned(), format!("Files: {}", skill.count)];
        let mut row = shared::row(name, &shared::line(name), &skill.description, if skill.file { "Checkmark" } else { "XMark" }, &notes, &actions);
        shared::tint(&mut row, if skill.file { "green" } else { "red" });
        row
    });
    let rows = rows.collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search skills", "actionIds": general}), rows);
    shared::finish(state, view, "Skills", root)
}

fn draw_skill(state: &mut Value, places: &Places, screen: &Value, fill: Option<(String, String)>) -> Result<Value, String> {
    let mut view = View::default();
    let create = screen["mode"] == "create";
    let mut actions = vec![view.submit("Save", "save-skill", Value::Null)];
    let mut name = shared::required(shared::field("TextField", "name", "Name", ui::text(screen, "name"), "my-skill"));
    let mut text = String::new();
    if create {
        actions.push(view.action("Import Skill from Zip", "push", json!({"s": "zip"})));
        name["props"]["actionId"] = json!(shared::fixed(&mut view, "typed-name"));
    } else {
        let path = skill_folder(places, ui::text(screen, "name"))?.join(FILE);
        if files::taken(&path) {
            text = read_text(&path).map_err(|reason| format!("SKILL.md cannot be edited here. {reason}."))?;
        }
        if !screen["mark"].is_string() {
            shared::change_top(state, &json!({"mark": shared::mark(&text)}));
        }
    }
    actions.push(view.submit("Copy to Clipboard", "copy-content", Value::Null));
    let mut content = shared::field("TextArea", "content", "SKILL.md Content", &text.replace("\r\n", "\n"), "The whole text of SKILL.md");
    if let Some((old, new)) = fill {
        shared::replace_text(&mut content, &old, &new);
    }
    let fields = vec![name, content, shared::remark("", "SKILL.md starts with the name of the skill and a description. Codex needs both.")];
    Ok(shared::finish(state, view, if create { "Create Skill" } else { "Edit Skill" }, shared::form(&actions, fields)))
}

/// What a file preview says and shows.
struct Preview {
    note: &'static str,
    text: String,
}

/// The entries that fit the typed words, and the previews of those that will be on screen.
fn previews(entries: Vec<Entry>, query: &str) -> Vec<(Entry, Option<Preview>)> {
    let mut room = PREVIEWS;
    let shown = entries.into_iter().filter(|entry| shared::matches(query, &[&entry.inside])).enumerate();
    shown
        .map(|(at, entry)| {
            let note = |note| Preview { note, text: String::new() };
            let preview = match entry.kind {
                Kind::Folder => None,
                _ if at >= shared::PAGE => None,
                Kind::Link => Some(note("This is a link or a special file. It is not opened here.")),
                Kind::File => Some(match read_text(&entry.path) {
                    Ok(text) => {
                        let start: String = text.chars().take(PREVIEW).collect();
                        if start.len() > room {
                            note("Search for this file to see its preview.")
                        } else {
                            room -= start.len();
                            Preview { note: if start.len() < text.len() { "Only the start is shown." } else { "" }, text: start }
                        }
                    }
                    Err(reason) if reason.contains("large") => note("File too large to preview."),
                    Err(reason) if reason.contains("text") => note("Only text files have a preview."),
                    Err(_) => note("The file could not be read."),
                }),
            };
            (entry, preview)
        })
        .collect()
}

fn language(name: &str) -> &'static str {
    let kind = Path::new(name).extension().unwrap_or_default().to_string_lossy().to_lowercase();
    match kind.as_str() {
        "md" => "markdown",
        "ts" | "tsx" => "typescript",
        "js" | "jsx" => "javascript",
        "yml" | "yaml" => "yaml",
        "py" => "python",
        "sh" => "bash",
        "json" => "json",
        "toml" => "toml",
        "xml" => "xml",
        "html" => "html",
        "css" => "css",
        _ => "",
    }
}

fn draw_files(state: &mut Value, skill: &str, folder: &Path, entries: &[(Entry, Option<Preview>)]) -> Value {
    let mut view = View::default();
    let title = shared::line(skill);
    let add = view.action("Add File or Folder", "push", json!({"s": "entry", "skill": skill}));
    let editor = view.action("Open Skill Folder in Editor", "edit", folder.to_string_lossy().into_owned());
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let general = [add.clone(), editor.clone(), refresh.clone()];
    if entries.is_empty() && ui::text(&shared::top(state), "q").is_empty() {
        return shared::notice(state, view, "No files found", "Add a file or a folder to this skill.", &general);
    }
    let rows = entries.iter().map(|(entry, preview)| {
        let path = entry.path.to_string_lossy().into_owned();
        let mut actions = vec![];
        let mut add = add.clone();
        match entry.kind {
            Kind::Folder => {
                actions.push(view.action(shared::REVEAL, "reveal", path));
                add = view.action("Add File or Folder", "push", json!({"s": "entry", "skill": skill, "folder": entry.inside}));
            }
            Kind::File => {
                actions.push(view.action("Open in Editor", "edit", path.as_str()));
                actions.push(view.action("Edit File", "push", json!({"s": "entry", "skill": skill, "edit": entry.inside})));
                actions.push(view.action("Copy File", "copy-file", path));
            }
            Kind::Link => {}
        }
        actions.extend([editor.clone(), add]);
        // Moving a link to the trash could take what it points to instead.
        if entry.kind != Kind::Link {
            actions.push(view.action("Delete", "delete-entry", json!({"skill": skill, "inside": entry.inside})));
            shared::danger(&mut view);
        }
        actions.push(refresh.clone());
        let name = shared::line(&entry.name);
        let place = shared::line(&entry.inside);
        let indent = if entry.depth > 0 { format!("{}├─ ", "│   ".repeat(entry.depth - 1)) } else { String::new() };
        let icon = if entry.kind == Kind::Folder { "Folder" } else { "Document" };
        let mut row = shared::row(&entry.inside, &format!("{indent}{name}"), if entry.depth > 0 { &place } else { "" }, icon, &[], &actions);
        let head = format!("## {}\n\n{}", ui::escape_markdown(&name), ui::escape_markdown(&place));
        let text = match preview {
            Some(preview) if preview.text.is_empty() => format!("{head}\n\n{}", preview.note),
            Some(preview) => format!("{head}\n\n{}\n\n{}", preview.note, shared::fence(language(&entry.name), &preview.text)),
            None => format!("{head}\n\nFolder"),
        };
        shared::aside(&mut row, &text, vec![]);
        row
    });
    let rows = rows.collect();
    let root = ui::node("List", json!({"isShowingDetail": true, "searchBarPlaceholder": "Search files", "actionIds": general}), rows);
    shared::finish(state, view, &title, root)
}

fn draw_entry(state: &mut Value, places: &Places, screen: &Value) -> Result<Value, String> {
    let mut view = View::default();
    let folder = skill_folder(places, ui::text(screen, "skill"))?;
    if let Some(inside) = screen["edit"].as_str() {
        let path = files::below(&folder, inside)?;
        let text = read_text(&path).map_err(|reason| format!("{} cannot be edited here. {reason}.", shared::line(inside)))?;
        if !screen["mark"].is_string() {
            shared::change_top(state, &json!({"mark": shared::mark(&text)}));
        }
        let save = view.submit("Save", "save-entry", Value::Null);
        let fields = vec![
            shared::required(shared::field("TextField", "entryPath", "Path", inside, "scripts/setup.sh")),
            shared::field("TextArea", "content", "Content", &text.replace("\r\n", "\n"), "The text of the file"),
        ];
        return Ok(shared::finish(state, view, "Edit File", shared::form(&[save], fields)));
    }
    let create = view.submit("Create", "save-entry", Value::Null);
    let mut kind = shared::field("Dropdown", "entryType", "Type", "file", "");
    let option = |value: &str, title: &str| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
    kind["children"] = json!([option("file", "File"), option("folder", "Folder")]);
    let mut fields = vec![
        kind,
        shared::required(shared::field("TextField", "entryPath", "Relative Path", "", "scripts/setup.sh")),
        shared::field("TextArea", "content", "Content", "", "Text of the file. Not used for a folder."),
    ];
    let inside = ui::text(screen, "folder");
    if !inside.is_empty() {
        fields.insert(0, shared::remark("In Folder", &shared::line(inside)));
    }
    Ok(shared::finish(state, view, "Add File or Folder", shared::form(&[create], fields)))
}

async fn draw_zip(state: &mut Value, screen: &Value, fill: Option<(String, String)>) -> Value {
    let mut view = View::default();
    let import = view.submit("Import", "import", Value::Null);
    let props = json!({"id": "zipFile", "title": "ZIP File", "allowMultipleSelection": false, "canChooseDirectories": false, "canChooseFiles": true, "required": true});
    let mut file = ui::node("Form.FilePicker", props, vec![]);
    file["props"]["actionId"] = json!(shared::fixed(&mut view, "chose-zip"));
    let mut name = shared::field("TextField", "skillName", "Skill Name", ui::text(screen, "filled"), "The name of the ZIP file");
    if let Some((old, new)) = fill {
        shared::replace_text(&mut name, &old, &new);
    }
    let zip = ui::text(screen, "zip").to_owned();
    let preview = match zip.is_empty() {
        true => Ok("Choose a ZIP file".to_owned()),
        false => shared::blocking(move || zipped::open(Path::new(&zip))?.skill()).await.map(|text| shared::clip(text.trim(), 5000)),
    };
    let preview = preview.unwrap_or_else(|reason| {
        file["props"]["error"] = json!(reason);
        "There is no preview".into()
    });
    let fields = vec![file, name, shared::remark("SKILL.md Preview", &preview)];
    shared::finish(state, view, "Import Skill from ZIP", shared::form(&[import], fields))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_at_the_start_are_read() {
        let (settings, rest) = front("---\r\nname: a\r\ndescription: \"Опиши: это\"\r\n---\r\n# Заголовок\r\n");
        assert_eq!((settings["description"].as_str(), rest), (Some("Опиши: это"), "# Заголовок\r\n"));
        for text in ["", "# a", "---", "---\nname: a\n", "--- x\n---\n", "a\n---\nname: a\n---\n"] {
            assert_eq!(front(text), (Value::Null, text), "{text:?}");
        }
        assert_eq!(front("---\n: [\n---\nx").0, Value::Null);
        assert_eq!(front("---\n---\nx"), (Value::Null, "x"));
    }

    #[test]
    fn names_and_texts_are_checked() {
        for (name, good) in [("a1", true), ("my-skill_2", true), ("a", false), ("-ab", false), ("Ab", false), ("a b", false), ("навык", false), ("..", false), ("", false)] {
            assert_eq!(check_name(name).is_ok(), good, "{name}");
        }
        assert!(check_name(&"a".repeat(64)).is_ok() && check_name(&"a".repeat(65)).is_err());
        assert_eq!(check_text("my-skill", &template("my-skill")), Ok(()));
        assert!(template("my-new_skill").contains("\n# My New Skill\n") && template(" ").is_empty());
        for bad in ["# a", "---\nname: b\ndescription: x\n---\n", "---\nname: a1\n---\n", "---\nname: a1\ndescription: ' '\n---\n"] {
            assert!(check_text("a1", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_untouched_template_follows_the_name() {
        assert_eq!(content("new", ""), template("new"));
        assert_eq!(content("new", &template("ne")), template("new"));
        let own = template("ne") + "Мой текст";
        assert_eq!(content("new", &own), own);
    }

    #[test]
    fn a_skill_folder_is_read_as_a_tree() {
        let place = tempfile::tempdir().unwrap();
        let skill = place.path().join("one");
        fs::create_dir_all(skill.join("scripts/глубже")).unwrap();
        for (name, text) in [("SKILL.md", "# Первый\n"), ("a.txt", "x"), ("scripts/run.sh", "echo"), ("scripts/глубже/b.bin", "\0"), (".hidden", "x")] {
            fs::write(skill.join(name), text).unwrap();
        }
        fs::write(place.path().join("file.md"), "x").unwrap();
        let skills = list(place.path()).unwrap().unwrap();
        assert_eq!((skills.len(), skills[0].count, skills[0].description.as_str(), skills[0].described), (1, 4, "Первый", false));
        let all = previews(walk(&skill), "");
        let names: Vec<&str> = all.iter().map(|(entry, _)| entry.inside.as_str()).collect();
        assert_eq!(names, ["scripts", "scripts/глубже", "scripts/глубже/b.bin", "scripts/run.sh", "a.txt", "SKILL.md"]);
        assert!(all[0].1.is_none() && all[2].1.as_ref().is_some_and(|preview| preview.text.is_empty()));
        assert_eq!(previews(walk(&skill), "run").len(), 1);
        assert!(list(&place.path().join("none")).unwrap().is_none());
    }

    #[test]
    fn a_changed_file_is_not_overwritten() {
        let place = tempfile::tempdir().unwrap();
        let path = place.path().join("a.md");
        fs::write(&path, "one\r\ntwo\r\n").unwrap();
        let mark = shared::mark("one\r\ntwo\r\n");
        overwrite(&path, "один\ntwo\n", &mark).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "один\r\ntwo\r\n");
        assert!(overwrite(&path, "x", &mark).unwrap_err().contains("Another program"));
        overwrite(&place.path().join("new.md"), "x", &shared::mark("")).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed() {
        use std::os::unix::fs::symlink;
        let place = tempfile::tempdir().unwrap();
        fs::create_dir_all(place.path().join("outside/deep")).unwrap();
        fs::write(place.path().join("outside/secret.txt"), "x").unwrap();
        let skills = place.path().join("skills");
        fs::create_dir_all(skills.join("one")).unwrap();
        symlink(place.path().join("outside"), skills.join("linked")).unwrap();
        symlink(place.path().join("outside"), skills.join("one/out")).unwrap();
        assert_eq!(list(&skills).unwrap().unwrap().len(), 1);
        let found = walk(&skills.join("one"));
        assert_eq!((found.len(), found[0].kind), (1, Kind::Link));
        assert!(overwrite(&skills.join("one/out"), "x", &shared::mark("")).is_err());
    }
}
