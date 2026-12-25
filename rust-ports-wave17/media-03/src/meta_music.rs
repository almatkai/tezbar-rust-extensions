//! Browsing folders of music and editing the tags of the files in them.
use crate::{files, kit::{self, text, After, App, Fault, View, ASIDE}, music_tags::{self as tags, FIELDS}};
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use std::{fs, path::{Path, PathBuf}, time::SystemTime};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Rows shown at first and added by "Load more". The tags of each are read from its file.
const STEP: u64 = 60;
/// File name endings that stand for a type of audio file.
const AUDIO: &[&str] = &[
    "3gpp", "aac", "adp", "adts", "aif", "aifc", "aiff", "amr", "ape", "au", "caf", "dts", "flac", "kar", "m2a", "m3a", "m3u", "m4a", "m4b", "mid", "midi", "mka", "mp2", "mp2a", "mp3", "mpc", "mpga", "oga",
    "ogg", "opus", "ra", "ram", "rmi", "s3m", "snd", "spx", "wav", "wave", "wax", "weba", "wma", "wv", "xm",
];

struct Music {
    folder: String,
    /// What is selected in File Explorer or Finder.
    selected: Option<PathBuf>,
}

fn is_audio(name: &str) -> bool {
    Path::new(name).extension().and_then(|ending| ending.to_str()).is_some_and(|ending| AUDIO.contains(&ending.to_lowercase().as_str()))
}

fn shown_name(name: &str) -> String {
    name.replacen(".localized", "", 1)
}

fn time(at: std::io::Result<SystemTime>) -> String {
    at.map(|at| DateTime::<Local>::from(at).format("%d %b %Y, %H:%M:%S").to_string()).unwrap_or_default()
}

/// Whether the file is only a placeholder of a cloud folder. Reading it would download it.
fn is_away(file: &fs::Metadata) -> bool {
    #[cfg(windows)]
    return {
        // FILE_ATTRIBUTE_OFFLINE and FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
        std::os::windows::fs::MetadataExt::file_attributes(file) & (0x1000 | 0x0040_0000) != 0
    };
    #[cfg(target_os = "macos")]
    return {
        // SF_DATALESS
        std::os::macos::fs::MetadataExt::st_flags(file) & 0x4000_0000 != 0
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = file;
        false
    }
}

/// The folders and audio files in `folder`, folders first, each by name.
fn entries(folder: &Path) -> Result<Vec<Value>, String> {
    let mut found: Vec<(bool, String, Value)> = vec![];
    for entry in fs::read_dir(folder).map_err(|error| files::failed("The folder could not be read", &error))?.flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        if name.starts_with('.') || name.ends_with(".DS_Store") || name.ends_with(".musiclibrary") {
            continue;
        }
        // Describes a link itself, so links are left out.
        let Ok(about) = entry.metadata() else { continue };
        if !(about.is_dir() || about.is_file() && is_audio(&name)) {
            continue;
        }
        let row = json!({
            "name": name, "folder": about.is_dir(), "size": about.len(), "created": time(about.created()), "updated": time(about.modified()), "away": is_away(&about),
        });
        found.push((!about.is_dir(), name.to_lowercase(), row));
    }
    found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    Ok(found.into_iter().map(|(_, _, row)| row).collect())
}

/// Reads the tags for one row. A file that cannot be read says so in its details.
async fn with_tags(folder: PathBuf, mut row: Value) -> Value {
    if row["folder"] == true || row["away"] == true {
        return row;
    }
    let path = folder.join(text(&row, "name"));
    match kit::blocking(move || tags::read(&path)).await {
        Ok(tags) => row["tags"] = tags,
        Err(error) => row["trouble"] = json!(error),
    }
    row
}

fn numbered(tags: &Value, number: &str, total: &str) -> String {
    match (text(tags, number), text(tags, total)) {
        ("", _) => String::new(),
        (number, "") => number.to_owned(),
        (number, total) => format!("{number} of {total}"),
    }
}

fn details(row: &Value) -> Vec<Option<Value>> {
    let folder = row["folder"] == true;
    let label = |title: &str, value: &str| kit::label(ASIDE, title, value);
    let mut rows = vec![
        kit::heading(ASIDE, "General Metadata"),
        label("Name", &shown_name(text(row, "name"))),
        label("Size", &if folder { String::new() } else { kit::bytes(&row["size"]) }),
        label("Created At", text(row, "created")),
        label("Updated At", text(row, "updated")),
    ];
    if folder {
        return rows;
    }
    rows.push(kit::heading(ASIDE, "Audio Metadata"));
    let tags = &row["tags"];
    for (name, title) in [("title", "Title"), ("artist", "Artist"), ("album", "Album"), ("albumArtist", "Album Artist"), ("composer", "Composer"), ("genre", "Genre"), ("year", "Year")] {
        rows.push(label(title, text(tags, name)));
    }
    rows.push(label("Track Number", &numbered(tags, "trackNumber", "trackTotal")));
    rows.push(label("Disc Number", &numbered(tags, "discNumber", "discTotal")));
    rows.push(label("Comment", text(tags, "comment")));
    rows.push(label("Tags", text(row, "trouble")));
    rows.push(label("Tags", if row["away"] == true { "Not read, because the file is still in the cloud" } else { "" }));
    rows
}

impl Music {
    fn draw_folder(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let folder = PathBuf::from(text(screen, "folder"));
        let title = shown_name(&folder.to_string_lossy());
        let detail = screen["detail"] != false;
        // Going up ends at the home folder.
        let up = folder.parent().filter(|_| !files::is_home(&folder)).map(|parent| view.action("Open Parent Directory", "folder", parent.to_string_lossy().into_owned()));
        let shared: Vec<String> = up.into_iter().chain([view.action("Toggle Detail View", "toggle", Value::Null)]).collect();
        kit::key(view, &["cmd", "shift"], "d");
        let shared: Vec<String> = shared.into_iter().chain([kit::refresh(view)]).collect();
        let found = kit::shelved(screen);
        let mut rows = vec![];
        let mut number = 0;
        for entry in found.iter() {
            let (name, path) = (shown_name(text(entry, "name")), folder.join(text(entry, "name")).to_string_lossy().into_owned());
            let (icon, title, action) = if entry["folder"] == true {
                ("raycast-folder", name, view.action("Open Directory", "folder", path.clone()))
            } else {
                number += 1;
                let edit = view.action("Edit Tags", "push", json!({"kind": "edit", "file": path}));
                kit::key(view, &["cmd"], "e");
                ("raycast-document", format!("{number}. {name}"), edit)
            };
            let mut row = kit::row(&path, &title, "", icon, &[], std::iter::once(action).chain(shared.iter().cloned()).collect());
            if detail {
                kit::aside(&mut row, "", details(entry));
            }
            rows.push(row);
        }
        if rows.is_empty() && text(screen, "query").is_empty() {
            rows.push(kit::row("none", "No audio files found", "", "raycast-warning", &[], shared.clone()));
        }
        let mut props = kit::searched(screen, "Search by file name");
        props["isShowingDetail"] = json!(detail && !found.is_empty());
        props["pagination"] = json!({"hasMore": screen["more"] == true});
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "Nothing Found", "No file or folder here has this in its name.", &shared));
        }
        (title, ui::node("List", props, rows))
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let tags = &screen["tags"];
        let fields = FIELDS.map(|(name, title)| {
            let hint = if matches!(name, "albumArtist" | "composer" | "genre") { format!("{title}, several with a semicolon between") } else { title.to_owned() };
            let kind = if name == "comment" { "TextArea" } else { "TextField" };
            kit::field(kind, name, title, screen, tags[name].clone(), json!({"placeholder": hint, "autoFocus": name == "artist"}))
        });
        let submit = view.submit("Update Tags", "save", Value::Null);
        (shown_name(&files::name(Path::new(text(screen, "file")))), kit::form(fields.to_vec(), vec![submit]))
    }

    async fn save(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let mut errors = vec![];
        let mut changes = vec![];
        for (name, _) in FIELDS {
            // Only what was edited is written, so all other tags stay as they are.
            let Some(typed) = payload["formValues"][name].as_str().filter(|typed| typed.trim() != text(&screen["tags"], name).trim()) else { continue };
            let empty = typed.trim().is_empty();
            if name == "albumArtist" && !empty && typed.split(';').any(|part| part.trim().is_empty()) {
                errors.push((name, "Enter a name between the semicolons".to_owned()));
            }
            let numeric = matches!(name, "year" | "trackNumber" | "trackTotal" | "discNumber" | "discTotal");
            if numeric && !empty && tags::whole(typed).is_none() {
                errors.push((name, "Enter a positive whole number".to_owned()));
            }
            changes.push((name, ui::bounded(&typed.replace('\r', ""), 100_000)));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let path = PathBuf::from(text(screen, "file"));
        let name = shown_name(&files::name(&path));
        if changes.is_empty() {
            return Ok(After::Back("Nothing Changed".into(), name));
        }
        kit::blocking(move || tags::write(&path, &changes)).await.map_err(|error| Fault::titled("Tags Not Updated", error))?;
        Ok(After::Return("Tags Updated".into(), name))
    }
}

impl App for Music {
    fn home(&self) -> Value {
        let folder = |path: &Path, later: bool| json!({"kind": "folder", "folder": path.to_string_lossy(), "search": kit::REMOTE, "query": "", "detail": true, "shown": STEP, "later": later});
        let usual = files::folder(&self.folder);
        match &self.selected {
            Some(path) if path.is_dir() => folder(path, false),
            // A selected document or picture says nothing about music.
            Some(path) if path.is_file() && is_audio(&files::name(path)) => json!([folder(&usual, true), {"kind": "edit", "file": path.to_string_lossy()}]),
            _ => folder(&usual, false),
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "edit" {
            let path = PathBuf::from(text(screen, "file"));
            screen["tags"] = kit::blocking(move || tags::read(&path)).await.map_err(|error| Fault::titled("Tags Could Not Be Read", error))?;
            return Ok(());
        }
        let folder = PathBuf::from(text(screen, "folder"));
        let place = folder.clone();
        let there = folder.is_absolute() && folder.is_dir();
        if !there {
            return Err(Fault::setup("Folder Not Found", format!("The folder {} does not exist. Choose your music folder in the extension settings.", folder.display())));
        }
        let mut found = kit::blocking(move || entries(&place)).await.map_err(|error| Fault::titled("Folder Not Readable", error))?;
        let query = text(screen, "query").to_lowercase();
        found.retain(|entry| text(entry, "name").to_lowercase().contains(&query));
        let shown = usize::try_from(screen["shown"].as_u64().unwrap_or(STEP)).unwrap_or(usize::MAX);
        screen["more"] = json!(found.len() > shown);
        found.truncate(shown);
        let rows = kit::fan_out(found, 8, |row| with_tags(folder.clone(), row)).await;
        kit::shelve(screen, rows);
        Ok(())
    }

    async fn more(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["more"] == true {
            screen["shown"] = json!(screen["shown"].as_u64().unwrap_or(0).saturating_add(STEP));
            self.load(ctx, screen).await?;
        }
        Ok(())
    }

    fn frame(&self, screen: &Value, _view: &mut View) -> Value {
        kit::searched(screen, "Search by file name")
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "edit" { self.draw_form(screen, view) } else { self.draw_folder(screen, view) }
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => self.save(payload, screen).await,
            "toggle" => {
                screen["detail"] = json!(screen["detail"] == false);
                Ok(After::Redraw)
            }
            "folder" => {
                screen["folder"] = data;
                screen["query"] = json!("");
                screen["shown"] = json!(STEP);
                Ok(After::Reload)
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let folder = Some(kit::preference(payload, "musicDir")).filter(|folder| !folder.is_empty()).unwrap_or_else(|| "~/Music".into());
    let look = op == "extension:run-command" && payload["preferences"]["useFinderSelection"] != false;
    let selected = if look { files::selected(ctx, true).await.into_iter().next() } else { None };
    kit::serve(&Music { folder, selected }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_shows_folders_and_audio_files() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["b.mp3", "A.FLAC", "Ж 🎵.ogg", "cover.jpg", ".hidden.mp3", "noend"] {
            fs::write(folder.path().join(name), "").unwrap();
        }
        for name in ["Zoo", "Music.localized", "x.musiclibrary"] {
            fs::create_dir(folder.path().join(name)).unwrap();
        }
        let found = entries(folder.path()).unwrap();
        assert_eq!(found.iter().map(|entry| text(entry, "name")).collect::<Vec<_>>(),["Music.localized", "Zoo", "A.FLAC", "b.mp3", "Ж 🎵.ogg"]);
        assert!(entries(&folder.path().join("missing")).is_err());
        assert_eq!(shown_name("Music.localized"), "Music");
    }

    #[test]
    fn numbers_are_shown_with_their_total() {
        let tags = json!({"a": "3", "b": "12", "c": ""});
        assert_eq!([numbered(&tags, "a", "b"), numbered(&tags, "a", "c"), numbered(&tags, "c", "b")], ["3 of 12", "3", ""]);
    }
}
