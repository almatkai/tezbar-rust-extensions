//! ShareX: starts its capture tools and browses the pictures and videos it saved.
use crate::{
    kit::{self, MAIN_KEY},
    launch, thumbnail,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, UNIX_EPOCH},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

#[cfg(feature = "fixture-network")]
#[path = "sharex/fake.rs"]
mod system;
#[cfg(not(feature = "fixture-network"))]
#[path = "sharex/windows.rs"]
mod system;

const DEFAULT_PROGRAM: &str = r"C:\Program Files\ShareX\ShareX.exe";
const VIDEOS: [&str; 3] = ["mp4", "webm", "avi"];
const PICTURES: [&str; 9] = ["png", "jpg", "jpeg", "gif", "bmp", "tif", "tiff", "webp", "apng"];
const PAGE: usize = 40;
/// One screen may hold 2 MB, and the app keeps 128 pictures.
const MOST_PREVIEWS: usize = 120;
const PREVIEW_BYTES: usize = 1_300_000;
const PREVIEW_SIZE: u32 = 240;
const MOST_FILES: usize = 5000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Capture {
    path: String,
    name: String,
    folder: String,
    /// Milliseconds since 1970.
    created: u64,
    video: bool,
}

/// The switch that opens a tool of ShareX.
fn switch(command: &str) -> Option<&'static str> {
    Some(match command {
        "capture-screenshot" | "capture-screenshot-delayed" => "-RectangleRegion",
        "capture-video" => "-ScreenRecorder",
        "capture-gif" => "-ScreenRecorderGIF",
        "ocr" => "-OCR",
        "color-picker" => "-ScreenColorPicker",
        "image-effects" => "-ImageEffects",
        "image-splitter" => "-ImageSplitter",
        "qr-code" => "-QRCode",
        "clipboard-upload" => "-ClipboardUpload",
        _ => return None,
    })
}

/// Seconds to wait: 3 unless a number was typed, at least 1.
fn delay(argument: &Value) -> Result<Duration, String> {
    let typed = kit::word(argument);
    if !typed.is_empty() && typed.parse::<f64>().is_err() {
        return Err("The delay is a number of seconds, such as 5".into());
    }
    Ok(Duration::from_secs_f64(kit::number(argument, 3.0, 1.0, 60.0)))
}

async fn start(ctx: &ExtensionContext, command: &str, switch: &'static str, payload: &Value) -> CoreResult {
    let program = match kit::preference(payload, "sharexPath") {
        empty if empty.is_empty() => DEFAULT_PROGRAM.to_owned(),
        path => path,
    };
    let program = PathBuf::from(program);
    if !program.is_file() {
        let place = program.display();
        return Err(format!("ShareX was not found at {place}. Install it, or set its path in the settings."));
    }
    let wait = match command {
        "capture-screenshot-delayed" => delay(&payload["argumentValues"]["delay"])?,
        // A moment for Tezbar's own window to disappear.
        _ => Duration::from_millis(250),
    };
    if command == "clipboard-upload" {
        let words = "ShareX sends what is on the clipboard to the service chosen in its settings. \
                     The upload can be public.";
        if !kit::confirm(ctx, "Upload the clipboard?", words, "Upload").await? {
            return Ok(sdk::no_view(""));
        }
    }
    kit::hide_window(ctx).await?;
    tokio::time::sleep(wait).await;
    kit::blocking(move || launch::detached(&program, &[switch.to_owned()])).await?;
    Ok(sdk::no_view(""))
}

fn millis(entry: &std::fs::Metadata) -> u64 {
    let time = entry.created().or_else(|_| entry.modified()).unwrap_or(UNIX_EPOCH);
    time.duration_since(UNIX_EPOCH).map_or(0, |age| age.as_millis() as u64)
}

fn capture(path: &Path, folder: &str, created: u64) -> Option<Capture> {
    let kind = path.extension()?.to_str()?.to_lowercase();
    let video = VIDEOS.contains(&kind.as_str());
    (video || PICTURES.contains(&kind.as_str())).then(|| Capture {
        path: path.to_string_lossy().into_owned(),
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        folder: folder.to_owned(),
        created,
        video,
    })
}

/// The captures in the folder itself and in its newest `limit` folders, newest first.
fn library(root: &Path, limit: usize) -> Result<Vec<Capture>, String> {
    let entries = std::fs::read_dir(root).map_err(|_| {
        format!("There is no folder {}. Take a first screenshot with ShareX, or set the path in the settings.", root.display())
    })?;
    let (mut found, mut folders) = (vec![], vec![]);
    for entry in entries.flatten() {
        let Ok(about) = entry.metadata() else { continue };
        if about.is_dir() {
            folders.push((millis(&about), entry.path()));
        } else {
            found.extend(capture(&entry.path(), "Screenshots", millis(&about)));
        }
    }
    folders.sort_by(|a, b| b.cmp(a));
    for (_, folder) in folders.into_iter().take(limit) {
        let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        // A folder that cannot be opened does not hide the others.
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            if let Some(about) = entry.metadata().ok().filter(|about| about.is_file()) {
                found.extend(capture(&entry.path(), &name, millis(&about)));
            }
        }
    }
    found.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| a.path.cmp(&b.path)));
    found.truncate(MOST_FILES);
    Ok(found)
}

/// Previews of the first captures, each made once and kept until the command closes.
fn previews(captures: &[Capture]) -> HashMap<String, String> {
    /// By path and time; `None` for a file that is not a readable picture.
    type Made = HashMap<(String, u64), Option<String>>;
    static MADE: OnceLock<Mutex<Made>> = OnceLock::new();
    let made = MADE.get_or_init(Mutex::default);
    let lock = || made.lock().unwrap_or_else(|e| e.into_inner());
    let wanted: Vec<&Capture> = captures.iter().filter(|c| !c.video).take(MOST_PREVIEWS).collect();
    let missing: Vec<&Capture> = {
        let known = lock();
        wanted.iter().copied().filter(|c| !known.contains_key(&(c.path.clone(), c.created))).collect()
    };
    std::thread::scope(|scope| {
        for part in missing.chunks(missing.len().div_ceil(4).max(1)) {
            scope.spawn(move || {
                for capture in part {
                    let picture = thumbnail::of_file(Path::new(&capture.path), PREVIEW_SIZE).ok();
                    lock().insert((capture.path.clone(), capture.created), picture);
                }
            });
        }
    });
    let known = lock();
    let mut room = PREVIEW_BYTES;
    let mut chosen = HashMap::new();
    for capture in wanted {
        let Some(Some(picture)) = known.get(&(capture.path.clone(), capture.created)) else { continue };
        if picture.len() > room {
            break;
        }
        room -= picture.len();
        chosen.insert(capture.path.clone(), picture.clone());
    }
    chosen
}

/// Sample pictures from a public service, for people who set up the grid before they have captures.
fn samples() -> Vec<Capture> {
    (1..=30)
        .map(|n| Capture {
            path: format!("https://picsum.photos/seed/tezbar-{n}/480/360"),
            name: format!("Sample {n}"),
            folder: "Sample pictures (Mock Mode)".into(),
            created: 1000 - n,
            video: false,
        })
        .collect()
}

fn tile(view: &mut View, capture: &Capture, preview: Option<&String>, sample: bool) -> Value {
    let path = capture.path.as_str();
    let mut ids = vec![view.action("Open", "open", path)];
    if !sample {
        let reveal = view.action("Show in Explorer", "reveal", path);
        kit::shortcut(view, &reveal, &[MAIN_KEY], "enter");
        let file = view.action("Copy File", "copy-file", path);
        kit::shortcut(view, &file, &[MAIN_KEY], "c");
        ids.extend([reveal, file]);
    }
    let copy = view.action("Copy Path", "copy", path);
    kit::shortcut(view, &copy, &[MAIN_KEY, "shift"], "c");
    ids.push(copy);
    if !sample {
        let delete = view.action("Delete File", "delete", path);
        kit::shortcut(view, &delete, &[MAIN_KEY], "d");
        kit::destructive(view, &delete);
        ids.push(delete);
    }
    let refresh = view.action("Refresh", "refresh", Value::Null);
    kit::shortcut(view, &refresh, &[MAIN_KEY], "r");
    ids.push(refresh);
    let glyph = if capture.video { "🎬" } else { "🖼️" };
    let content = if sample { path } else { preview.map_or(glyph, String::as_str) };
    let props = json!({"id": path, "title": capture.name, "content": {"source": content}, "actionIds": ids});
    ui::node("Grid.Item", props, vec![])
}

fn columns(payload: &Value) -> u64 {
    kit::number(&payload["preferences"]["gridColumns"], 5.0, 2.0, 8.0) as u64
}

async fn show(payload: &Value, state: &mut Value, reload: bool) -> Value {
    let sample = kit::flag(payload, "mockMode", false);
    let mut problem = None;
    if reload {
        let found = if sample {
            Ok(samples())
        } else {
            let folder = match kit::preference(payload, "screenshotsPath") {
                empty if empty.is_empty() => {
                    dirs::document_dir().unwrap_or_default().join("ShareX").join("Screenshots")
                }
                path => PathBuf::from(path),
            };
            let limit = kit::number(&payload["preferences"]["folderLimit"], 5.0, 1.0, 100.0) as usize;
            kit::blocking(move || library(&folder, limit)).await
        };
        problem = found.as_ref().err().cloned();
        state["captures"] = json!(found.unwrap_or_default());
    }
    let all: Vec<Capture> = serde_json::from_value(state["captures"].clone()).unwrap_or_default();
    let search = kit::word(&state["search"]).to_lowercase();
    let hits: Vec<Capture> = all
        .into_iter()
        .filter(|c| search.split_whitespace().all(|word| format!("{} {}", c.folder, c.name).to_lowercase().contains(word)))
        .collect();
    let shown = (state["shown"].as_u64().unwrap_or(0) as usize).max(PAGE);
    let more = hits.len() > shown;
    let visible: Vec<Capture> = hits.into_iter().take(shown).collect();
    let pictures = if sample {
        HashMap::new()
    } else {
        let visible = visible.clone();
        kit::blocking(move || Ok(previews(&visible))).await.unwrap_or_default()
    };

    let mut view = View::default();
    let children = if visible.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let settings = view.action("Open Settings", "settings", Value::Null);
        let (title, words) = match &problem {
            Some(reason) => ("The library could not be opened", reason.as_str()),
            None if !search.is_empty() => ("Nothing found", "No capture has this name."),
            None => ("No captures yet", "Pictures and videos that ShareX saves appear here."),
        };
        vec![ui::empty("Grid.EmptyView", title, words, &[refresh, settings])]
    } else {
        // Folders follow each other by their newest capture, which is the order they appear in.
        let mut sections: Vec<(&str, Vec<Value>)> = vec![];
        for capture in &visible {
            let item = tile(&mut view, capture, pictures.get(&capture.path), sample);
            match sections.iter_mut().find(|(folder, _)| *folder == capture.folder) {
                Some((_, items)) => items.push(item),
                None => sections.push((&capture.folder, vec![item])),
            }
        }
        sections.into_iter().map(|(title, items)| ui::node("Grid.Section", json!({"title": title}), items)).collect()
    };
    let props = json!({
        "columns": columns(payload), "aspectRatio": kit::preference(payload, "aspectRatio"),
        "searchBarPlaceholder": "Search captures", "__hasServerSearch": true, "filtering": false,
        "pagination": {"hasMore": more, "pageSize": PAGE},
    });
    view.finish(state, "ShareX Library", ui::node("Grid", props, children))
}

/// `None` when the person said no.
async fn delete(ctx: &ExtensionContext, path: String) -> Result<Option<Result<String, String>>, String> {
    let name = Path::new(&path).file_name().unwrap_or_default().to_string_lossy().into_owned();
    if !kit::confirm(ctx, "Delete this file?", &format!("{name} goes to the Recycle Bin."), "Delete").await? {
        return Ok(None);
    }
    Ok(Some(kit::blocking(move || system::trash(Path::new(&path))).await.map(|()| format!("Deleted {name}"))))
}

async fn browse(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"search": payload["searchText"]});
            return Ok(show(payload, state, true).await);
        }
        "extension:search-text-changed" => {
            state["search"] = payload["searchText"].clone();
            state["shown"] = json!(PAGE);
            return Ok(show(payload, state, false).await);
        }
        "extension:load-more" => {
            state["shown"] = json!(state["shown"].as_u64().unwrap_or(0).max(PAGE as u64) + PAGE as u64);
            return Ok(show(payload, state, false).await);
        }
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let path = kit::word(&data);
    let gone = !path.starts_with("https://") && matches!(verb.as_str(), "open" | "reveal" | "copy-file" | "delete") && !Path::new(&path).is_file();
    if gone {
        return Ok(kit::with_notice(show(payload, state, true).await, Err("That file is no longer there".into())));
    }
    match verb.as_str() {
        "open" if path.starts_with("https://") => ui::open_url(ctx, &path).await,
        "open" => {
            ui::checked(sdk::open(ctx, &path).await?, "Windows could not open the file")?;
            Ok(sdk::unchanged())
        }
        "reveal" => {
            ctx.host("host.shell.reveal", json!({"path": path})).await?;
            Ok(sdk::unchanged())
        }
        "copy-file" => {
            ctx.host("host.clipboard.writeFiles", json!({"paths": [path]})).await?;
            Ok(ui::hud("Copied the file"))
        }
        "copy" => ui::copy_text(ctx, &path, "Copied the path").await,
        "settings" => kit::open_settings(ctx).await,
        "delete" => match delete(ctx, path).await? {
            Some(outcome) => Ok(kit::with_notice(show(payload, state, true).await, outcome)),
            None => Ok(sdk::unchanged()),
        },
        _ => Ok(show(payload, state, true).await),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if command == "browse-library" {
        return browse(ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    start(ctx, command, switch(command).ok_or(kit::UNKNOWN)?, payload).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_are_kept_sensible() {
        assert_eq!(delay(&json!("")).unwrap(), Duration::from_secs(3));
        assert_eq!(delay(&json!("0")).unwrap(), Duration::from_secs(1));
        assert_eq!(delay(&json!("9999")).unwrap(), Duration::from_secs(60));
        assert!(delay(&json!("потом")).is_err());
    }

    #[test]
    fn the_library_keeps_the_newest_folders() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        for name in ["2026-01", "2026-02", "2026-03"] {
            std::fs::create_dir(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("Снимок 🙂.PNG"), b"").unwrap();
            std::fs::write(root.join(name).join("notes.txt"), b"").unwrap();
            // Folders are told apart by the time they were made.
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::write(root.join("clip.mp4"), b"").unwrap();
        let found = library(root, 2).unwrap();
        let names: Vec<(&str, bool)> = found.iter().map(|c| (c.folder.as_str(), c.video)).collect();
        assert_eq!(names, [("Screenshots", true), ("2026-03", false), ("2026-02", false)]);
        assert!(library(&root.join("none"), 2).unwrap_err().contains("There is no folder"));
    }
}
