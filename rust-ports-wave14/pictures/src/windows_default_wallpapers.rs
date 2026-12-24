//! The wallpapers that come with Windows: preview, set or copy one without changing the theme.
//! The command exists only on Windows; other systems have no such pictures.
use crate::shared;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "browser";
const SIZES: &[(&str, &str)] = &[("2", "Large"), ("3", "Medium"), ("4", "Small")];
const MOST: usize = 80;

/// The collections of Windows 10 and 11 by the folder they are in.
const GROUPS: &[(&str, &str)] = &[
    ("Wallpaper/Windows", "Windows"),
    ("Wallpaper/ThemeA", "Glow"),
    ("Wallpaper/ThemeB", "Captured Motion"),
    ("Wallpaper/ThemeC", "Sunrise"),
    ("Wallpaper/ThemeD", "Flow"),
    ("Wallpaper/Theme1", "First Theme"),
    ("Wallpaper/Theme2", "Second Theme"),
    ("Wallpaper/Spotlight", "Spotlight"),
    ("Screen", "Lock Screen"),
    ("touchkeyboard", "Touch Keyboard"),
];

/// The folder that holds them. Test builds use a folder of their own.
#[cfg(feature = "fixture-network")]
fn web_folder() -> Result<PathBuf, String> {
    std::env::var_os("TEZBAR_W14_WEB_ROOT").map(PathBuf::from).ok_or_else(|| "The test gave no wallpaper folder".into())
}

#[cfg(not(feature = "fixture-network"))]
fn web_folder() -> Result<PathBuf, String> {
    let root = std::env::var_os("SystemRoot").ok_or("Windows did not say where it is installed")?;
    Ok(Path::new(&root).join("Web"))
}

#[derive(Debug, PartialEq)]
struct Wallpaper {
    name: String,
    file: String,
    path: PathBuf,
}

/// "TouchKeyboardThemeDark001" becomes "2 - Dark"; the pictures of a theme are only numbered.
fn name(folder: &str, stem: &str, position: usize) -> String {
    let lower = stem.to_ascii_lowercase();
    for (part, label) in [("touchkeyboardthemelight", "Light"), ("touchkeyboardthemedark", "Dark")] {
        if let Some(number) = lower.strip_prefix(part).and_then(|n| n.parse::<u32>().ok()) {
            return format!("{} - {label}", number.saturating_add(1));
        }
    }
    match (folder, lower.as_str()) {
        ("Wallpaper/Windows", "img0") => "Light".into(),
        ("Wallpaper/Windows", "img19") => "Dark".into(),
        _ => position.to_string(),
    }
}

/// Numbers inside a name sort by value: img9 comes before img10.
fn order(stem: &str) -> (String, u64) {
    let letters = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    (letters.to_lowercase(), stem.get(letters.len()..).and_then(|n| n.parse().ok()).unwrap_or(0))
}

fn scan(root: &Path) -> Result<Vec<(&'static str, Vec<Wallpaper>)>, String> {
    let mut groups = vec![];
    let mut left = MOST;
    for (folder, title) in GROUPS {
        let dir = folder.split('/').fold(root.to_owned(), |path, part| path.join(part));
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                let extension = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
                matches!(extension.as_str(), "jpg" | "jpeg" | "png") && path.is_file()
            })
            .collect();
        let stem = |path: &Path| path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        files.sort_by_cached_key(|path| order(&stem(path)));
        files.truncate(left);
        left -= files.len();
        let items: Vec<Wallpaper> = files
            .into_iter()
            .enumerate()
            .map(|(index, path)| Wallpaper {
                name: name(folder, &stem(&path), index + 1),
                file: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                path,
            })
            .collect();
        if !items.is_empty() {
            groups.push((*title, items));
        }
    }
    if groups.is_empty() { Err("This computer has no built-in wallpapers in the Windows folder.".into()) } else { Ok(groups) }
}

fn actions(view: &mut View, payload: &Value, path: &str, open: bool) -> Vec<String> {
    let mut found = vec![];
    if !open {
        found.push(("previewWallpaper", view.action("Preview Wallpaper", "preview", path)));
    }
    found.push(("setWallpaper", view.action("Set Wallpaper", "set", path)));
    found.push(("copyWallpaper", view.action("Copy Wallpaper", "copy-image", path)));
    let first = ui::text(&payload["preferences"], "primaryAction");
    found.sort_by_key(|(name, _)| *name != first);
    found.into_iter().map(|(_, id)| id).collect()
}

async fn grid(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    state["screen"] = json!("grid");
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let size = Some(ui::text(&saved, "columns")).filter(|size| SIZES.iter().any(|(value, _)| value == size)).unwrap_or("3");
    let mut view = View::default();
    let sizes = view.dropdown("Tile size", size, "size", SIZES.iter().copied());
    let props = json!({
        "columns": size.parse::<u32>().unwrap_or(3),
        "searchBarPlaceholder": "Filter wallpapers",
        "searchBarAccessory": sizes,
    });
    let sections = match shared::blocking(|| scan(&web_folder()?)).await {
        Err(reason) => vec![shared::nothing(&mut view, true, "No wallpapers found", &reason, vec![])],
        Ok(groups) => {
            let paths = groups.iter().flat_map(|(_, items)| items).map(|item| item.path.clone()).collect();
            let mut previews = shared::previews(ctx, paths, 240).await?.into_iter();
            let mut sections = vec![];
            for (title, items) in &groups {
                let mut tiles = vec![];
                for item in items {
                    let path = item.path.to_string_lossy();
                    let ids = actions(&mut view, payload, &path, false);
                    let content = previews.next().flatten();
                    let label = format!("{title} {}", item.name);
                    let props = json!({"id": path, "title": label, "subtitle": item.file, "content": content, "actionIds": ids});
                    tiles.push(ui::node("Grid.Item", props, vec![]));
                }
                sections.push(ui::node("Grid.Section", json!({"title": title}), tiles));
            }
            sections
        }
    };
    Ok(shared::finish(view, state, "Windows Wallpapers", ui::node("Grid", props, sections)))
}

async fn preview(ctx: &ExtensionContext, payload: &Value, state: &mut Value, path: &str) -> CoreResult {
    let (cache, file) = (ctx.paths.data_dir.join("previews"), PathBuf::from(path));
    let picture = shared::blocking(move || shared::preview(&cache, &file, 1280)).await?;
    state["screen"] = json!("preview");
    state["path"] = json!(path);
    let mut view = View::default();
    let mut ids = actions(&mut view, payload, path, true);
    ids.push(view.action("Show in Folder", "reveal", path));
    ids.push(view.action("Back to Wallpapers", "back", Value::Null));
    let back = view.callback("back", Value::Null);
    let file = Path::new(path).file_name().unwrap_or_default().to_string_lossy().into_owned();
    let markdown = format!("![{}]({picture})", ui::escape_markdown(&file));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids, "backActionId": back}), vec![]);
    Ok(shared::finish(view, state, &format!("Preview of {file}"), root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => grid(ctx, payload, state).await,
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            let path = data.as_str().unwrap_or_default().to_owned();
            match verb.as_str() {
                "preview" => preview(ctx, payload, state, &path).await,
                "set" => {
                    shared::set_wallpaper(ctx, Path::new(&path), false).await?;
                    Ok(ui::toast("Wallpaper set", "", true))
                }
                "copy-image" => {
                    let bytes = shared::blocking(move || shared::read(Path::new(&path))).await?;
                    Ok(ui::hud(shared::copy_picture(ctx, bytes).await?))
                }
                "size" => {
                    let wanted = ui::text(&payload["formValues"], "value").to_owned();
                    if SIZES.iter().any(|(value, _)| *value == wanted) {
                        sdk::update_store(ctx, STORE, move |store| {
                            store["columns"] = json!(wanted);
                            Ok(())
                        })
                        .await?;
                    }
                    grid(ctx, payload, state).await
                }
                "" if state["screen"] == "preview" => {
                    let path = ui::text(state, "path").to_owned();
                    preview(ctx, payload, state, &path).await
                }
                _ => grid(ctx, payload, state).await,
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collections_are_named_and_sorted() {
        let dir = tempfile::tempdir().unwrap();
        assert!(scan(dir.path()).is_err());
        for path in ["Wallpaper/ThemeA/img10.jpg", "Wallpaper/ThemeA/img9.jpg", "Wallpaper/Windows/img0.jpg", "touchkeyboard/TouchKeyboardThemeDark001.JPG", "Screen/readme.txt"] {
            let path = path.split('/').fold(dir.path().to_owned(), |path, part| path.join(part));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
        let groups = scan(dir.path()).unwrap();
        let rows: Vec<(&str, Vec<(&str, &str)>)> =
            groups.iter().map(|(title, items)| (*title, items.iter().map(|i| (i.name.as_str(), i.file.as_str())).collect())).collect();
        assert_eq!(rows[0], ("Windows", vec![("Light", "img0.jpg")]));
        assert_eq!(rows[1], ("Glow", vec![("1", "img9.jpg"), ("2", "img10.jpg")]));
        assert_eq!(rows[2], ("Touch Keyboard", vec![("2 - Dark", "TouchKeyboardThemeDark001.JPG")]));
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn odd_names_do_no_harm() {
        assert_eq!(order("img99999999999999999999999"), ("img".into(), 0));
        assert_eq!(order("обои7"), ("обои".into(), 7));
        assert_eq!(name("Screen", "touchkeyboardthemedark4294967295", 3), "4294967295 - Dark");
        assert_eq!(name("Screen", "", 3), "3");
    }
}
