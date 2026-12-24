//! Fork Repositories: the repositories known to the Fork Git client, as a list and as a menu.
use crate::launch::{self, App};
use crate::{kit, places};
use serde_json::{json, Value};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const WEBSITE: &str = "https://fork.dev/";
/// The name of the menu, of its command and of the background task that keeps it.
const MENU: &str = "menu-bar";
/// The app allows 128 menu entries in all.
const MENU_ROWS: usize = 110;

#[derive(Clone, Debug, PartialEq)]
struct Repo {
    name: String,
    path: String,
}

type Groups = Vec<(String, Vec<Repo>)>;

/// Where Fork keeps its list; newer versions write the first file.
fn data_files() -> [PathBuf; 2] {
    let folder = places::local_data().join(if cfg!(windows) { "ForkData" } else { "com.DanPristupov.Fork" });
    ["repositories.toml", "repositories.json"].map(|name| folder.join(name))
}

fn parse(text: &str, toml: bool) -> Result<Vec<Repo>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let data: Value = if toml {
        toml::from_str(text).map_err(|e| e.message().to_owned())?
    } else {
        serde_json::from_str(text).map_err(|e| e.to_string())?
    };
    let list = ["repositories", "repository"].iter().find_map(|key| data[*key].as_array());
    Ok(list
        .into_iter()
        .flatten()
        .filter(|entry| !ui::text(entry, "path").trim().is_empty())
        .map(|entry| {
            let path = places::expand(ui::text(entry, "path"));
            let name = Some(ui::text(entry, "name").trim()).filter(|name| !name.is_empty());
            Repo { name: name.map_or_else(|| places::name(&path), str::to_owned), path: path.to_string_lossy().into_owned() }
        })
        .collect())
}

/// The repositories that still exist, by name. A missing file is an empty list.
async fn load() -> Result<Vec<Repo>, String> {
    let read = || {
        let Some(file) = data_files().into_iter().find(|file| file.is_file()) else { return Ok(vec![]) };
        let problem = |reason: String| format!("Could not read Fork's list in {}: {reason}", file.display());
        let size = file.metadata().map_err(|e| problem(e.to_string()))?.len();
        if size > 16 * 1024 * 1024 {
            return Err(problem("the file is too large".into()));
        }
        let text = std::fs::read_to_string(&file).map_err(|e| problem(e.to_string()))?;
        let mut repos = parse(&text, file.extension().is_some_and(|e| e == "toml")).map_err(problem)?;
        let mut seen = std::collections::HashSet::new();
        repos.retain(|repo| Path::new(&repo.path).is_dir() && seen.insert(places::key(&repo.path)));
        repos.sort_by_cached_key(|repo| (repo.name.to_lowercase(), repo.path.clone()));
        Ok(repos)
    };
    tokio::task::spawn_blocking(read).await.map_err(|e| e.to_string())?
}

fn grouped(repos: impl IntoIterator<Item = Repo>) -> Groups {
    let mut groups: Groups = Vec::new();
    for repo in repos {
        let folder = places::parent(&repo.path);
        match groups.iter_mut().find(|(known, _)| *known == folder) {
            Some((_, list)) => list.push(repo),
            None => groups.push((folder, vec![repo])),
        }
    }
    groups
}

fn heading(folder: &str, count: usize) -> String {
    format!("{} ({count} {})", places::display(folder), if count == 1 { "repository" } else { "repositories" })
}

/// The chosen application, and Fork itself wherever its installer puts it.
async fn find(ctx: &ExtensionContext, app: &App) -> Result<String, String> {
    if app.name == "Fork" {
        let usual = if cfg!(windows) {
            let folder = places::local_data().join("Fork");
            [folder.join("Fork.exe"), folder.join("current").join("Fork.exe")]
        } else {
            [PathBuf::from("/Applications/Fork.app"), places::home().join("Applications/Fork.app")]
        };
        if let Some(path) = usual.iter().find(|path| path.exists()) {
            return Ok(path.to_string_lossy().into_owned());
        }
    }
    app.find(ctx).await
}

fn fork() -> App {
    App { name: "Fork".into(), path: String::new() }
}

async fn open_in(ctx: &ExtensionContext, app: &App, path: &str) -> Result<(), String> {
    let program = find(ctx, app).await?;
    launch::open_with(ctx, path, &program).await?;
    if cfg!(target_os = "macos") && app.name == "Fork" {
        // The first call only starts Fork when it was not running yet.
        launch::open_with(ctx, path, &program).await?;
    }
    Ok(())
}

async fn list(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let mut view = View::default();
    if let Some(path) = state["picker"].as_str() {
        let root = kit::app_picker(ctx, &mut view, path, &query).await;
        return kit::settled(view.finish(state, "Open With", root));
    }
    let refresh = view.action("Refresh", "refresh", Value::Null);
    if find(ctx, &fork()).await.is_err() {
        let command = if cfg!(windows) { "winget install Fork.Fork" } else { "brew install --cask fork" };
        let text = format!(
            "# Fork is not installed\n\nThis extension opens the repositories of the Fork Git client. Get it from [fork.dev]({WEBSITE}), or run:\n\n{}",
            kit::fence("", command)
        );
        let actions = [view.action("Download Fork", "download", Value::Null), refresh];
        let root = ui::node("Detail", json!({"markdown": text, "actionIds": actions}), vec![]);
        return kit::settled(view.finish(state, "Fork Repositories", root));
    }
    let (rows, total) = match load().await {
        Err(reason) => (vec![ui::empty("List.EmptyView", "Repositories are not available", &reason, std::slice::from_ref(&refresh))], 0),
        Ok(repos) if repos.is_empty() => {
            let hint = "Add a repository in Fork, then refresh.";
            (vec![ui::empty("List.EmptyView", "Fork has no repositories yet", hint, std::slice::from_ref(&refresh))], 0)
        }
        Ok(repos) => {
            let total = repos.len();
            let matching = |repo: &Repo| crate::search::contains(&query, &format!("{} {}", repo.name, repo.path));
            let mut rows = Vec::new();
            for (folder, repos) in grouped(repos.into_iter().filter(matching).take(kit::PAGE)) {
                let items = repos
                    .iter()
                    .map(|repo| {
                        let mut act = |title: &str, verb: &str| view.action(title, verb, repo.path.as_str());
                        let actions = vec![
                            act("Open in Fork", "open"),
                            act("Open With…", "with"),
                            act(if cfg!(windows) { "Show in File Explorer" } else { "Show in Finder" }, "reveal"),
                            act("Copy Path", "copy"),
                        ];
                        let mut row = ui::list_item(&repo.path, &repo.name, "", None, actions);
                        row["props"]["icon"] = json!("Folder");
                        row
                    })
                    .collect();
                rows.push(ui::section(&heading(&folder, repos.len()), items));
            }
            if rows.is_empty() {
                rows.push(ui::empty("List.EmptyView", "No repositories found", "Try another name or folder.", &[]));
            }
            (rows, total)
        }
    };
    let placeholder = if total > kit::PAGE { format!("Search {total} repositories…") } else { "Search repositories…".into() };
    let root = kit::list(&placeholder, rows, &[refresh]);
    kit::settled(view.finish(state, "Fork Repositories", root))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if command == MENU {
        return match op {
            "extension:run-command" => show_menu(ctx, &payload["preferences"]).await,
            _ => Ok(sdk::unchanged()),
        };
    }
    match op {
        "extension:run-command" => *state = json!({"query": ui::text(payload, "searchText")}),
        "extension:search-text-changed" => state["query"] = json!(ui::text(payload, "searchText")),
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let path = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "open" => {
                    open_in(ctx, &fork(), path).await?;
                    kit::hide(ctx).await;
                    return Ok(ui::hud("Opened in Fork"));
                }
                "with-app" => {
                    launch::open_with(ctx, ui::text(&data, "path"), ui::text(&data, "app")).await?;
                    kit::hide(ctx).await;
                    return Ok(ui::hud("Opened"));
                }
                "reveal" => return kit::reveal(ctx, path).await,
                "copy" => return ui::copy_text(ctx, path, "Path copied").await,
                "download" => return ui::open_url(ctx, WEBSITE).await,
                "with" => {
                    state["picker"] = json!(path);
                    state["query"] = json!("");
                }
                "back" => {
                    state["picker"] = Value::Null;
                    state["query"] = json!("");
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(list(ctx, state).await)
}

/// The preferences of the menu while it is shown.
static SHOWN: Mutex<Option<Value>> = Mutex::new(None);

fn shown() -> Option<Value> {
    SHOWN.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_shown(value: Option<Value>) {
    *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = value;
}

fn entry_id(path: &str) -> String {
    let mut hasher = DefaultHasher::new();
    places::key(path).hash(&mut hasher);
    format!("repo-{:016x}", hasher.finish())
}

fn entry(id: &str, title: &str) -> Value {
    json!({"id": id, "title": title})
}

/// Menu entries for the repositories: directly when they share a folder, else one submenu each.
fn repository_entries(groups: &[(String, Vec<Repo>)]) -> Vec<Value> {
    let mut left = MENU_ROWS;
    let mut entries = Vec::new();
    for (number, (folder, repos)) in groups.iter().enumerate() {
        if left < 2 {
            break;
        }
        let rows: Vec<Value> = repos
            .iter()
            .take(left - 1)
            .map(|repo| entry(&entry_id(&repo.path), &title(&repo.name)))
            .collect();
        left -= rows.len() + 1;
        let mut head = entry(&format!("folder-{number}"), &title(&heading(folder, repos.len())));
        if groups.len() == 1 {
            head["kind"] = json!("section");
            entries.push(head);
            entries.extend(rows);
        } else {
            head["kind"] = json!("submenu");
            head["items"] = json!(rows);
            entries.push(head);
        }
    }
    entries
}

/// The app refuses empty titles.
fn title(text: &str) -> String {
    Some(ui::clean_line(text, 180)).filter(|t| !t.is_empty()).unwrap_or_else(|| "-".into())
}

async fn draw(ctx: &ExtensionContext, preferences: &Value) -> Result<(), String> {
    let app = App::chosen(preferences, "application").unwrap_or_else(fork);
    let label = |id: &str, text: &str| {
        let mut row = entry(id, &title(text));
        row["kind"] = json!("section");
        row
    };
    let mut entries = if find(ctx, &app).await.is_err() {
        let mut rows = vec![label("problem", &format!("{} was not found", app.name))];
        if app.name == "Fork" {
            rows.push(entry("download", "Download Fork…"));
        }
        rows
    } else {
        match load().await {
            Err(reason) => vec![label("problem", &reason)],
            Ok(repos) if repos.is_empty() => vec![label("problem", "Fork has no repositories yet")],
            Ok(repos) => repository_entries(&grouped(repos)),
        }
    };
    let mut all = entry("all", "Show All Repositories…");
    all["commandName"] = json!("fork-repositories");
    entries.extend([
        json!({"id": "line", "title": "-", "kind": "separator"}),
        all,
        entry("refresh", "Refresh"),
        entry("settings", "Settings…"),
        entry("hide", "Remove This Menu"),
    ]);
    let tray = json!({
        "resourceId": MENU, "title": "", "tooltip": "Fork repositories",
        "icon": "resources/icon.png", "items": entries,
    });
    kit::effect(ctx, "host.tray.set", tray).await?;
    Ok(())
}

async fn retain(ctx: &ExtensionContext, preferences: &Value) -> Result<(), String> {
    let lease = json!({"key": MENU, "durable": true, "data": {"application": preferences["application"]}});
    let reply = ctx.host("host.background.retain", lease).await?;
    (reply["retained"] == true).then_some(()).ok_or_else(|| "Tezbar could not keep the menu running".into())
}

async fn hide_menu(ctx: &ExtensionContext) -> CoreResult {
    set_shown(None);
    let released = ctx.host("host.background.release", json!({"key": MENU})).await;
    ctx.host("host.tray.remove", json!({"resourceId": MENU})).await?;
    released?;
    Ok(sdk::unchanged())
}

/// Redraws the menu when Fork changes its list. Runs as long as the extension.
pub fn watch(ctx: &ExtensionContext) -> Result<(), String> {
    fn stamp() -> [Option<SystemTime>; 2] {
        data_files().map(|file| file.metadata().and_then(|facts| facts.modified()).ok())
    }
    let context = ctx.clone();
    ctx.spawn(async move {
        let mut last = stamp();
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let Some(preferences) = shown() else { continue };
            let now = stamp();
            if now != last && draw(&context, &preferences).await.is_ok() {
                last = now;
            }
        }
    })
}

async fn show_menu(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    let shown = match draw(ctx, preferences).await {
        Ok(()) => retain(ctx, preferences).await,
        failed => failed,
    };
    if let Err(reason) = shown {
        let _ = hide_menu(ctx).await;
        return Err(reason);
    }
    set_shown(Some(preferences.clone()));
    Ok(sdk::no_view(if cfg!(windows) { "Added to the notification area" } else { "Added to the menu bar" }))
}

/// Brings the menu back after Tezbar restarted.
pub async fn activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != MENU {
        return Err("Unknown background task".into());
    }
    let preferences = &params["data"];
    retain(ctx, preferences).await?;
    set_shown(Some(preferences.clone()));
    draw(ctx, preferences).await?;
    Ok(json!(true))
}

/// A click in the menu. Nobody sees an error returned from here, so it becomes a notification.
pub async fn clicked(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != MENU {
        return Err("Unknown menu".into());
    }
    if let Err(reason) = follow(ctx, ui::text(params, "actionId")).await {
        let note = json!({"id": "fork-menu", "title": "Fork Repositories", "body": reason});
        kit::effect(ctx, "host.notifications.show", note).await?;
    }
    Ok(sdk::unchanged())
}

async fn follow(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    let preferences = shown().ok_or("The menu is no longer active. Run Show Repositories again.")?;
    match id {
        "hide" => hide_menu(ctx).await.map(drop),
        "settings" => kit::open_settings(ctx).await.map(drop),
        "download" => ui::open_url(ctx, WEBSITE).await.map(drop),
        "refresh" => draw(ctx, &preferences).await,
        _ => {
            let repo = load().await?.into_iter().find(|repo| entry_id(&repo.path) == id);
            let repo = repo.ok_or("That repository is no longer in Fork's list. Refresh the menu.")?;
            let app = App::chosen(&preferences, "application").unwrap_or_else(fork);
            open_in(ctx, &app, &repo.path).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(path: PathBuf) -> Repo {
        Repo { name: places::name(&path), path: path.to_string_lossy().into_owned() }
    }

    #[test]
    fn both_file_formats_are_read() {
        let toml = "\u{feff}[[repository]]\nname = \"Сайт\"\npath = '/code/site'\nopened = 5\n[[repository]]\npath = '/code/second/'\n[[repository]]\nname = 'none'\n";
        let names: Vec<_> = parse(toml, true).unwrap().into_iter().map(|r| r.name).collect();
        assert_eq!(names, ["Сайт", "second"]);
        let json = r#"{"categories": [], "repositories": [{"id": 1, "name": "a", "path": "/code/a"}, 7, {"path": 4}]}"#;
        assert_eq!(parse(json, false).unwrap().len(), 1);
        assert_eq!(parse("", true).unwrap(), []);
        assert!(parse("[[repository", true).is_err() && parse("{", false).is_err());
    }

    #[test]
    fn the_menu_stays_within_its_limit() {
        fn count(rows: &[Value]) -> usize {
            rows.iter().map(|row| 1 + row["items"].as_array().map_or(0, |inner| count(inner))).sum()
        }
        let many = (0..90).flat_map(|f| (0..5).map(move |n| repo(Path::new("/code").join(format!("f{f}")).join(format!("р{n}")))));
        let rows = repository_entries(&grouped(many));
        assert!(rows[0]["kind"] == "submenu" && count(&rows) <= MENU_ROWS, "{}", count(&rows));
        let one = repository_entries(&grouped((0..500).map(|n| repo(Path::new("/code").join(n.to_string())))));
        assert_eq!((count(&one), &one[0]["kind"]), (MENU_ROWS, &json!("section")));
        assert_eq!(repository_entries(&[]), Vec::<Value>::new());
    }

    #[test]
    fn menu_ids_differ_between_repositories() {
        assert_ne!(entry_id("/a"), entry_id("/b"));
        assert_eq!(entry_id("/a").len(), 21);
    }
}
