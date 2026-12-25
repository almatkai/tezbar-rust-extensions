//! Prism Launcher: starts Minecraft instances, joins their servers and shows their screenshots.
mod files;
mod instances;
mod nbt;
mod ping;

use crate::{kit::{self, array, icon, tag, text, After, App, Fault, Row, View, Why}, pictures};
use instances::Only;
use serde_json::{json, Value};
use std::{collections::HashMap, path::{Path, PathBuf}, sync::Mutex};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::task::JoinSet;

const STORE: &str = "favorites";
/// Screenshots that are added each time the end is reached.
const PAGE: usize = 30;
/// Pictures are part of the view, which may hold two megabytes.
const PICTURES: usize = 1_300_000;

struct Prism {
    command: String,
    install: Value,
    folder: Value,
}

/// A path of the settings: a text, an application, or the default for every system.
fn setting(raw: &Value) -> Option<PathBuf> {
    let own = if cfg!(windows) { "Windows" } else { "macOS" };
    let path = raw.as_str().or(raw["path"].as_str()).or(raw[own].as_str())?.trim();
    let below = path.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']));
    let path = match below {
        Some(rest) => kit::home()?.join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(path),
    };
    path.is_absolute().then_some(path)
}

/// The program behind the chosen file: an app on macOS, a program or a shortcut to it on Windows.
fn program(path: &Path) -> Option<PathBuf> {
    let ends = |path: &Path, ending: &str| path.extension().is_some_and(|end| end.eq_ignore_ascii_case(ending));
    if !cfg!(windows) {
        return (ends(path, "app") && path.is_dir()).then(|| path.to_owned());
    }
    let target = if ends(path, "lnk") { PathBuf::from(nbt::shortcut(&std::fs::read(path).ok()?)?) } else { path.to_owned() };
    (ends(&target, "exe") && target.is_file()).then_some(target)
}

impl Prism {
    /// The launcher and the folder with its instances.
    fn places(&self) -> Result<(PathBuf, PathBuf), Fault> {
        let missing = |what: &str, path: Option<&PathBuf>| {
            let place = path.map_or("the chosen place".to_owned(), |path| path.display().to_string());
            Fault::setup("Prism Launcher Was Not Found", format!("There is no {what} at {place}. Install Prism Launcher, or choose the right place in the extension settings."))
        };
        let (app, folder) = (setting(&self.install), setting(&self.folder));
        let start = app.as_deref().and_then(program).ok_or_else(|| missing("Prism Launcher", app.as_ref()))?;
        let folder = folder.clone().filter(|folder| folder.is_dir()).ok_or_else(|| missing("folder with instances", folder.as_ref()))?;
        Ok((start, folder))
    }

    async fn launch(&self, ctx: &ExtensionContext, arguments: &[&str], said: String) -> Result<After, Fault> {
        let (start, _) = self.places()?;
        let arguments = arguments.iter().map(|argument| (*argument).to_owned()).collect();
        files::start(start, arguments).await.map_err(|error| Fault::titled("Prism Launcher Did Not Start", error))?;
        kit::hide(ctx).await;
        Ok(After::Said(said, String::new()))
    }
}

/// Reads the disk away from the threads that answer Tezbar.
async fn reading<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, Fault> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "Reading the instances was interrupted".into())
}

async fn favorites(ctx: &ExtensionContext, kind: &str) -> Result<Vec<String>, Fault> {
    let store = sdk::read_store(ctx, STORE).await?;
    Ok(array(&store[kind]).iter().filter_map(|id| id.as_str().map(str::to_owned)).collect())
}

/// Leaves out the pictures that no longer fit.
fn afford(rows: &mut [Value], key: &str) {
    let mut used = 0;
    for row in rows {
        used += text(row, key).len();
        if used > PICTURES {
            row[key] = Value::Null;
        }
    }
}

fn unreadable(folder: &Path) -> Fault {
    Fault::setup("The Instances Cannot Be Read", format!("Tezbar may not read {}. Check the folder in the extension settings.", folder.display()))
}

async fn list_instances(ctx: &ExtensionContext, folder: PathBuf, only: Only) -> Result<Value, Fault> {
    let chosen = favorites(ctx, "instances").await?;
    let place = folder.clone();
    let mut rows = reading(move || instances::all(&folder, &chosen, only)).await?.map_err(|_| unreadable(&place))?;
    afford(&mut rows, "icon");
    Ok(json!(rows))
}

/// The servers of one instance, or the favorite servers of all.
async fn list_servers(ctx: &ExtensionContext, folder: PathBuf, one: Option<String>) -> Result<Vec<Value>, Fault> {
    let (chosen, first) = (favorites(ctx, "servers").await?, favorites(ctx, "instances").await?);
    let place = folder.clone();
    let work = move || -> std::io::Result<Vec<Value>> {
        let all = one.is_none();
        let sources = match one {
            Some(id) => vec![json!({"id": id, "icon": instances::icon(&folder, &id)})],
            None => instances::all(&folder, &first, Only::WithServers)?,
        };
        let mut rows: Vec<Value> = vec![];
        for source in sources {
            for mut server in instances::servers(&folder, text(&source, "id")) {
                let address = text(&server, "address").to_owned();
                let favorite = chosen.contains(&address);
                // A server that several instances know is shown once.
                if all && (!favorite || rows.iter().any(|row| row["address"] == address)) {
                    continue;
                }
                server["favorite"] = json!(favorite);
                server["home"] = source["name"].clone();
                if server["icon"].is_null() {
                    server["icon"] = source["icon"].clone();
                }
                rows.push(server);
            }
        }
        instances::sort(&mut rows);
        afford(&mut rows, "icon");
        Ok(rows)
    };
    reading(work).await?.map_err(|_| unreadable(&place))
}

/// Small copies of the screenshots that are shown. They are made once per picture.
async fn thumbnails(rows: &mut [Value]) {
    static MADE: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);
    fn made<T>(work: impl FnOnce(&mut HashMap<String, Value>) -> T) -> T {
        let mut guard = MADE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        work(guard.get_or_insert_with(HashMap::new))
    }
    let key = |row: &Value| format!("{}\n{}", text(row, "path"), text(row, "stamp"));
    let mut waiting: Vec<(String, PathBuf)> = rows.iter().map(|row| (key(row), PathBuf::from(text(row, "path")))).filter(|(key, _)| !made(|made| made.contains_key(key))).collect();
    let mut running = JoinSet::new();
    loop {
        while running.len() < 6 {
            let Some((key, path)) = waiting.pop() else { break };
            running.spawn_blocking(move || (key, photo(&path, 240)));
        }
        match running.join_next().await {
            Some(Ok((key, copy))) => drop(made(|made| made.insert(key, json!(copy)))),
            Some(Err(_)) => {}
            None => break,
        }
    }
    for row in rows.iter_mut() {
        row["picture"] = made(|made| made.get(&key(row)).cloned().unwrap_or_default());
    }
    afford(rows, "picture");
}

fn photo(path: &Path, side: u32) -> Option<String> {
    let small = std::fs::metadata(path).is_ok_and(|known| known.len() <= 64 * 1024 * 1024);
    small.then(|| std::fs::read(path).ok()).flatten().and_then(|raw| pictures::photo(&raw, side))
}

impl App for Prism {
    fn home(&self, _payload: &Value) -> Value {
        match self.command.as_str() {
            "join-server" => json!({"kind": "join"}),
            "favorite-servers" => json!({"kind": "favorites", "live": true}),
            "minecraft-screenshots" => json!({"kind": "albums"}),
            _ => json!({"kind": "index"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, why: Why) -> Result<(), Fault> {
        let (_, folder) = self.places()?;
        let id = text(screen, "id").to_owned();
        match text(screen, "kind") {
            "index" => screen["rows"] = list_instances(ctx, folder, Only::All).await?,
            "join" => screen["rows"] = list_instances(ctx, folder, Only::WithServers).await?,
            "albums" => screen["rows"] = list_instances(ctx, folder, Only::WithPictures).await?,
            "servers" | "favorites" => {
                if why != Why::Again {
                    let rows = list_servers(ctx, folder, Some(id).filter(|id| !id.is_empty())).await?;
                    ping::ask_all(ctx, rows.iter().map(|row| text(row, "address").to_owned()).filter(|address| !address.is_empty()).collect())?;
                    screen["rows"] = json!(rows);
                }
                for row in screen["rows"].as_array_mut().into_iter().flatten() {
                    row["status"] = ping::status(text(row, "address"));
                }
            }
            "album" => {
                if matches!(why, Why::Asked | Why::Again) {
                    screen["all"] = json!(reading(move || instances::screenshots(&folder, &id)).await?);
                }
                let wanted = text(screen, "query").to_lowercase();
                let mut rows: Vec<Value> = array(&screen["all"]).iter().filter(|row| text(row, "name").to_lowercase().contains(&wanted)).cloned().collect();
                let shown = PAGE.saturating_mul(screen["pages"].as_u64().and_then(|pages| usize::try_from(pages).ok()).unwrap_or(1));
                screen["more"] = json!(rows.len() > shown);
                rows.truncate(shown);
                thumbnails(&mut rows).await;
                screen["rows"] = json!(rows);
            }
            _ => {
                let path = PathBuf::from(text(screen, "path"));
                screen["picture"] = json!(reading(move || photo(&path, 1100)).await?);
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let refresh = kit::refresh(view);
        let rows = array(&screen["rows"]);
        let (title, hint, search) = match text(screen, "kind") {
            "album" => return (text(screen, "name").to_owned(), draw_album(screen, view, refresh)),
            "picture" => {
                let markdown = screen["picture"].as_str().map_or_else(|| "This screenshot cannot be shown. Its file is damaged or gone.".to_owned(), |picture| format!("![Screenshot]({picture})"));
                let actions = picture_actions(screen, view);
                return (text(screen, "name").to_owned(), kit::detail(&markdown, vec![], actions));
            }
            "servers" => (text(screen, "name"), ("No Servers Found", "This instance has no servers in its list."), "Search servers"),
            "favorites" => ("Favorite Servers", ("No Favorite Servers", "Add servers to the favorites in Join Server to see them here."), "Search favorite servers"),
            "join" => ("Join Server", ("No Servers Found", "No instance has a list of servers yet."), "Search instances by name, version or loader"),
            "albums" => ("Minecraft Screenshots", ("No Screenshots Found", "No instance has any screenshots yet."), "Search instances by name, version or loader"),
            _ => ("Launch Instance", ("No Instances Found", "Create an instance in Prism Launcher first."), "Search instances by name, version or loader"),
        };
        let mut items: Vec<Value> = rows.iter().enumerate().map(|(index, row)| if row["address"].is_string() { server(index, row, screen, view, &refresh) } else { instance(row, text(screen, "kind"), view, &refresh) }).collect();
        if items.is_empty() {
            items.push(ui::empty("List.EmptyView", hint.0, hint.1, std::slice::from_ref(&refresh)));
        }
        (title.to_owned(), kit::list(items, json!({"searchBarPlaceholder": search, "actionIds": [refresh]})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (id, name, path) = (text(&data, "id"), text(&data, "name"), PathBuf::from(text(&data, "path")));
        match verb {
            "launch" => self.launch(ctx, &["--launch", id], format!("Launching {name}")).await,
            "show" => self.launch(ctx, &["--show", id], format!("Opening {name}")).await,
            "join" => self.launch(ctx, &["--launch", id, "--server", text(&data, "address")], format!("Joining {name}")).await,
            "folder" => {
                let folder = instances::game(&self.places()?.1, id).ok_or_else(|| Fault::titled("No Minecraft Folder", "This instance has no Minecraft folder yet. Launch it once first."))?;
                ui::checked(ctx.host("host.shell.open", json!({"target": folder.to_string_lossy()})).await?, "Tezbar could not open the folder")?;
                kit::hide(ctx).await;
                Ok(After::Stay)
            }
            "favorite" => {
                let (kind, own) = if data["address"].is_string() { ("servers", text(&data, "address").to_owned()) } else { ("instances", id.to_owned()) };
                let key = own.clone();
                let added = kit::change(ctx, STORE, move |store| {
                    let mut list = array(&store[kind]).to_vec();
                    let before = list.len();
                    list.retain(|entry| *entry != key.as_str());
                    let added = list.len() == before;
                    if added {
                        list.push(json!(key));
                    }
                    if !store.is_object() {
                        *store = json!({});
                    }
                    store[kind] = json!(list);
                    Ok(added)
                })
                .await?;
                let field = if kind == "servers" { "address" } else { "id" };
                let only = screen["kind"] == "favorites";
                if let Some(rows) = screen["rows"].as_array_mut() {
                    rows.iter_mut().filter(|row| row[field] == own.as_str()).for_each(|row| row["favorite"] = json!(added));
                    rows.retain(|row| !only || row["favorite"] == true);
                    instances::sort(rows);
                }
                Ok(After::Said(if added { "Added to Favorites" } else { "Removed from Favorites" }.into(), name.to_owned()))
            }
            "image" => {
                ui::checked(ctx.host("host.clipboard.writeImage", json!({"path": path.to_string_lossy()})).await?, "Tezbar could not copy the image")?;
                Ok(After::Said("Image Copied".into(), name.to_owned()))
            }
            "reveal" | "view" if !path.is_file() => Err(Fault::titled("The Screenshot Is Gone", "Its file no longer exists. Refresh the list.")),
            "reveal" => {
                ui::checked(ctx.host("host.shell.reveal", json!({"path": path.to_string_lossy()})).await?, "Tezbar could not show the file")?;
                Ok(After::Stay)
            }
            "view" => {
                ui::checked(ctx.host("host.shell.open", json!({"target": path.to_string_lossy()})).await?, "Tezbar could not open the file")?;
                Ok(After::Stay)
            }
            "save" => Ok(After::Said("Saved to Downloads".into(), files::save(path).await?.display().to_string())),
            "trash" => {
                let place = if cfg!(windows) { "Recycle Bin" } else { "Trash" };
                if !kit::confirm(ctx, &format!("Move this screenshot to the {place}?"), name, &format!("Move to {place}")).await? {
                    return Ok(After::Stay);
                }
                files::trash(path).await.map_err(|error| Fault::titled("The Screenshot Was Not Moved", error))?;
                let said = (format!("Moved to the {place}"), name.to_owned());
                Ok(if screen["kind"] == "picture" { After::Done(said.0, said.1) } else { After::Changed(said.0, said.1) })
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn favorite(row: &Value, view: &mut View, about: &Value) -> String {
    let id = view.action(if row["favorite"] == true { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", about.clone());
    kit::key(view, &["cmd", "shift"], "p");
    id
}

fn picture(row: &Value, otherwise: &str) -> Value {
    row["icon"].as_str().map_or_else(|| icon(otherwise, "#7AB55C"), |source| json!({"source": source}))
}

fn instance(row: &Value, kind: &str, view: &mut View, refresh: &str) -> Value {
    let about = json!({"id": row["id"], "name": row["name"]});
    let mut actions = match kind {
        "join" => vec![view.action("View Servers", "push", json!({"kind": "servers", "live": true, "id": row["id"], "name": row["name"]}))],
        "albums" => vec![view.action("View Screenshots", "push", json!({"kind": "album", "server": true, "id": row["id"], "name": row["name"]}))],
        _ => vec![],
    };
    if kind != "albums" {
        actions.push(view.action("Launch Instance", "launch", about.clone()));
    }
    if kind == "index" {
        actions.push(favorite(row, view, &about));
        actions.push(view.action("Open Instance Window", "show", about.clone()));
        kit::key(view, &["cmd", "shift"], "i");
        actions.push(view.action(if cfg!(windows) { "Open Minecraft Folder in File Explorer" } else { "Open Minecraft Folder in Finder" }, "folder", about));
        kit::key(view, &["cmd", "shift"], "o");
    }
    actions.push(refresh.to_owned());
    let loader = format!("{} {}", text(row, "loader"), text(row, "build"));
    let mut version = tag(text(row, "version"), "blue");
    version["tooltip"] = json!(format!("Minecraft {} {}", text(row, "version"), loader.trim()).trim());
    let mut accessories = vec![version];
    if row["favorite"] == true {
        accessories.push(json!({"icon": icon("star", "yellow"), "tooltip": "Favorite"}));
    }
    Row {
        id: text(row, "id"),
        title: text(row, "name"),
        subtitle: text(row, "loader"),
        icon: picture(row, "layers"),
        accessories,
        keywords: [text(row, "version"), text(row, "loader")].into_iter().filter(|word| !word.is_empty()).map(str::to_owned).collect(),
        actions,
    }
    .build()
}

fn server(index: usize, row: &Value, screen: &Value, view: &mut View, refresh: &str) -> Value {
    let address = text(row, "address");
    let about = json!({"id": row["instance"], "name": row["name"], "address": address});
    let mut actions = vec![];
    if !address.is_empty() {
        actions.push(view.action("Join Server", "join", about.clone()));
        kit::key(view, &["cmd", "shift"], "j");
    }
    if screen["kind"] == "servers" {
        actions.push(view.action("Launch Instance", "launch", json!({"id": row["instance"], "name": screen["name"]})));
    }
    if !address.is_empty() {
        actions.push(favorite(row, view, &about));
        actions.push(kit::copy(view, "Copy Server Address", address, "Address copied"));
        kit::key(view, &["cmd"], "c");
    }
    actions.push(refresh.to_owned());
    let status = &row["status"];
    let mut accessories = vec![match status["online"].as_bool() {
        Some(true) => {
            let mut players = tag(format!("{}/{}", status["players"], status["most"]), "green");
            players["tooltip"] = status["version"].clone();
            players
        }
        Some(false) => tag("Offline", "red"),
        None if status.is_null() && !address.is_empty() => tag("Checking…", "secondary-text"),
        None => Value::Null,
    }];
    if row["favorite"] == true {
        accessories.push(json!({"icon": icon("star", "yellow")}));
    }
    let subtitle = if screen["kind"] == "servers" { address } else { text(row, "home") };
    Row { id: &format!("{index}-{address}"), title: text(row, "name"), subtitle, icon: picture(row, "globe"), accessories, actions, ..Row::default() }.build()
}

fn picture_actions(row: &Value, view: &mut View) -> Vec<String> {
    let about = json!({"path": row["path"], "name": row["name"]});
    let mut actions = vec![];
    let mut add = |title: &str, verb: &str, modifiers: &[&str], key: &str| {
        actions.push(view.action(title, verb, about.clone()));
        if !key.is_empty() {
            kit::key(view, modifiers, key);
        }
    };
    add("Copy Image", "image", &["cmd"], "c");
    add(if cfg!(windows) { "Show in File Explorer" } else { "Show in Finder" }, "reveal", &["cmd", "shift"], "o");
    add("Open Screenshot", "view", &[], "");
    add("Save to Downloads", "save", &["cmd"], "s");
    actions.push(kit::copy(view, "Copy Path", text(row, "path"), "Path copied"));
    kit::key(view, &["cmd", "shift"], "c");
    actions.push(kit::danger(view, if cfg!(windows) { "Move to Recycle Bin" } else { "Move to Trash" }, "trash", about));
    kit::key(view, &["ctrl"], "x");
    actions
}

fn draw_album(screen: &Value, view: &mut View, refresh: String) -> Value {
    let mut tiles: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|row| {
            let mut actions = vec![view.action("Quick Look", "push", json!({"kind": "picture", "path": row["path"], "name": row["name"]}))];
            actions.extend(picture_actions(row, view));
            actions.push(refresh.clone());
            let content = row["picture"].as_str().map_or_else(|| icon("document", "#8E8E93"), |picture| json!({"source": picture}));
            kit::tile(text(row, "path"), text(row, "name"), "", content, actions)
        })
        .collect();
    if tiles.is_empty() {
        let hint = if text(screen, "query").is_empty() { "This instance has no screenshots yet." } else { "No screenshot has this in its name." };
        tiles.push(ui::empty("Grid.EmptyView", "No Screenshots Found", hint, std::slice::from_ref(&refresh)));
    }
    ui::node("Grid", json!({
        "columns": 5, "aspectRatio": "16/9", "fit": "fill", "searchBarPlaceholder": "Search screenshots", "__hasServerSearch": true, "filtering": false,
        "searchText": text(screen, "query"), "pagination": {"hasMore": screen["more"], "pageSize": PAGE}, "actionIds": [refresh],
    }), tiles)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let prism = Prism { command: command.to_owned(), install: preferences["installPath"].clone(), folder: preferences["instancesPath"].clone() };
    kit::serve(&prism, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_of_every_shape_are_understood() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().to_string_lossy().into_owned();
        for shape in [json!(path), json!({"name": "Prism Launcher", "path": path}), json!({"Windows": path, "macOS": path})] {
            assert_eq!(setting(&shape).as_deref(), Some(folder.path()));
        }
        assert!(setting(&json!("relative/path")).is_none() && setting(&json!("")).is_none() && setting(&Value::Null).is_none());
        assert!(program(folder.path()).is_none());
    }

    #[test]
    fn pictures_stay_within_the_limit() {
        let mut rows = vec![json!({"p": "x".repeat(1_000_000)}), json!({"p": "x".repeat(400_000)}), json!({"p": null})];
        afford(&mut rows, "p");
        assert!(rows[0]["p"].is_string() && rows[1]["p"].is_null());
    }
}
