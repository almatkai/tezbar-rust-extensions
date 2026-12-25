//! Repo Launcher: the projects inside chosen folders, opened with applications, commands or on the web.
mod remote;
mod shell;

use crate::{files, kit::{self, array, heading, strings, text, After, App, Fault, Page, Row, Setup, View, ROWS}};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// `{"folders": [path], "commands": [{"id", "title", "command"}]}`
const STORE: &str = "repo-launcher";
/// How a launch command names an application: as the original does, or by its path where the system
/// has no such names.
const BUNDLE: &str = "bundleId:";
const PROGRAM: &str = "appPath:";

const PAGES: [(&str, &str); 6] = [("Repo Site", ""), ("Issues", "/issues"), ("Pull Requests", "/pulls"), ("Commits", "/commits"), ("Actions", "/actions"), ("Compare Branches", "/compare")];

const SHOW: &str = if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" };

fn projects(folders: &[String]) -> Value {
    let (mut found, mut missing) = (vec![], vec![]);
    for folder in folders {
        let Ok(entries) = std::fs::read_dir(folder) else {
            missing.push(folder);
            continue;
        };
        let mut inside: Vec<PathBuf> = entries.filter_map(Result::ok).filter(|e| e.file_type().is_ok_and(|kind| kind.is_dir())).map(|e| e.path()).collect();
        inside.sort_by_key(|path| path.to_string_lossy().to_lowercase());
        for path in inside.iter().take(5000) {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            found.push(json!({"name": name, "parent": folder, "path": path.to_string_lossy(), "site": remote::site(path)}));
        }
    }
    json!({"projects": found, "missing": missing})
}

/// What a launch command stands for, as the value in the form's list of applications.
fn value_of(app: &Value) -> String {
    let bundle = text(app, "bundleId");
    if bundle.is_empty() { format!("{PROGRAM}{}", text(app, "path")) } else { format!("{BUNDLE}{bundle}") }
}

fn moved(commands: &mut Vec<Value>, id: &str, way: &str) {
    let Some(from) = commands.iter().position(|command| command["id"] == id) else { return };
    let command = commands.remove(from);
    let to = match way {
        "top" => 0,
        "up" => from.saturating_sub(1),
        "down" => (from + 1).min(commands.len()),
        _ => commands.len(),
    };
    commands.insert(to, command);
}

async fn applications(ctx: &ExtensionContext) -> Result<Value, Fault> {
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let mut apps: Vec<Value> = array(&apps).iter().filter(|app| !text(app, "path").is_empty() && !text(app, "name").is_empty()).cloned().collect();
    apps.sort_by_key(|app| text(app, "name").to_lowercase());
    Ok(json!(apps))
}

async fn open_with(ctx: &ExtensionContext, folder: &str, app: &str) -> Result<After, Fault> {
    // A path that ends with a backslash would swallow the quote behind it.
    let folder = if cfg!(windows) && folder.ends_with('\\') { format!("{folder}.") } else { folder.to_owned() };
    kit::effect(ctx, "host.shell.openWithApp", json!({"path": folder, "appPath": app}), "The application could not be opened").await?;
    Ok(After::Stay)
}

async fn launch(ctx: &ExtensionContext, command: &Value, folder: &str) -> Result<After, Fault> {
    let (title, raw) = (text(command, "title"), text(command, "command"));
    if let Some(path) = raw.strip_prefix(PROGRAM) {
        return open_with(ctx, folder, path).await;
    }
    if let Some(bundle) = raw.strip_prefix(BUNDLE) {
        let apps = applications(ctx).await?;
        let app = array(&apps).iter().find(|app| text(app, "bundleId").eq_ignore_ascii_case(bundle));
        let app = app.ok_or_else(|| Fault::titled("Application Not Found", format!("{title} is not installed. Edit this launch command in the settings of Repo Launcher.")))?;
        return open_with(ctx, folder, text(app, "path")).await;
    }
    shell::run(ctx, raw, Path::new(folder)).await.map_err(|reason| Fault::titled(&format!("{title} Failed"), reason))?;
    kit::said(&format!("Opened with {title}"), "")
}

struct Repos(Setup);

impl App for Repos {
    fn home(&self, payload: &Value) -> Value {
        if self.0.command == "settings" {
            return json!({"kind": "settings"});
        }
        json!({"kind": "projects", "server": true, "query": text(payload, "searchText")})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "projects" if screen["searching"] == true && screen["projects"].is_array() => {}
            "projects" => {
                let store = sdk::read_store(ctx, STORE).await?;
                let folders = strings(&store["folders"]);
                screen["commands"] = store["commands"].clone();
                let found = kit::blocking(move || projects(&folders)).await?;
                screen["projects"] = found["projects"].clone();
                screen["missing"] = found["missing"].clone();
            }
            "settings" => {
                let store = sdk::read_store(ctx, STORE).await?;
                screen["folders"] = store["folders"].clone();
                screen["commands"] = store["commands"].clone();
            }
            "command" | "apps" if screen["apps"].is_null() => screen["apps"] = applications(ctx).await?,
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "settings" => settings(screen, view),
            "folder" => {
                let picker = json!({"allowMultipleSelection": false, "canChooseDirectories": true, "canChooseFiles": false});
                let fields = vec![
                    kit::describe("Select a Containing Directory", "A folder that holds your projects, such as ~/Code. Every folder inside it counts as a project."),
                    kit::field("FilePicker", "dir", "Directory", screen, json!([]), picker),
                ];
                let submit = view.submit("Submit", "add-folder", Value::Null);
                Page::new("New Containing Directory", kit::form(fields, vec![submit]))
            }
            "command" => command_form(screen, view),
            "apps" => {
                let path = text(screen, "path");
                let fits: Vec<&Value> = array(&screen["apps"]).iter().filter(|app| kit::matches(text(screen, "query"), &[text(app, "name")])).collect();
                let rows: Vec<Value> = fits.iter().take(ROWS).map(|app| {
                    let open = view.action("Open", "open-with", json!({"path": path, "app": app["path"]}));
                    Row { id: text(app, "path"), title: text(app, "name"), actions: vec![open], ..Row::default() }.build()
                }).collect();
                let title = heading("Applications", rows.len(), fits.len());
                let children = if rows.is_empty() { vec![ui::empty("List.EmptyView", "No Applications Found", "Try another name.", &[])] } else { vec![ui::section(&title, rows)] };
                Page::new("Open With", kit::list(children, kit::searchable(screen, json!({"searchBarPlaceholder": "Search applications"}))))
            }
            _ => project_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let folder = data.as_str().unwrap_or(text(&data, "path")).to_owned();
        if matches!(verb, "launch" | "open-with" | "reveal") && !Path::new(&folder).is_dir() {
            return Err(Fault::titled("Folder Not Found", "It was moved or deleted. Refresh the list."));
        }
        match verb {
            "launch" => launch(ctx, &data["command"], &folder).await,
            "open-with" => open_with(ctx, &folder, text(&data, "app")).await,
            "reveal" => {
                files::reveal(ctx, Path::new(&folder)).await?;
                Ok(After::Stay)
            }
            "add-folder" => {
                let Some(path) = kit::chosen(&payload["formValues"]["dir"]).into_iter().next().filter(|path| Path::new(path).is_absolute() && Path::new(path).is_dir()) else {
                    return Err(kit::invalid(screen, payload, &[("dir", "Choose a folder that exists".into())]));
                };
                let shown = path.clone();
                change(ctx, "folders", move |folders| {
                    if !folders.iter().any(|known| *known == path) {
                        folders.push(json!(path));
                    }
                })
                .await?;
                Ok(After::Done("Directory Added".into(), shown))
            }
            "remove-folder" => {
                change(ctx, "folders", move |folders| folders.retain(|known| *known != folder)).await?;
                Ok(After::Changed("Directory Removed".into(), "The folder itself was not touched".into()))
            }
            "move" => {
                change(ctx, "commands", move |commands| moved(commands, text(&data, "id"), text(&data, "way"))).await?;
                Ok(After::Reload)
            }
            "remove-command" => {
                let title = text(&data, "title").to_owned();
                if !kit::confirm(ctx, &format!("Remove {title}?"), "This launch command is deleted from Repo Launcher.", "Remove").await? {
                    return Ok(After::Stay);
                }
                change(ctx, "commands", move |commands| commands.retain(|command| command["id"] != data["id"])).await?;
                Ok(After::Changed("Launch Command Removed".into(), title))
            }
            // Another application was chosen: it fills the two fields below.
            "app" => {
                let value = text(&payload["formValues"], "value");
                let app = array(&screen["apps"]).iter().find(|app| value_of(app) == value);
                let filled = json!({"app": value, "title": app.map(|app| text(app, "name")).unwrap_or_default(), "command": value});
                screen["filled"] = filled;
                screen["errors"] = Value::Null;
                Ok(After::Redraw)
            }
            "save-command" => save_command(ctx, payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

async fn change(ctx: &ExtensionContext, list: &'static str, work: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), Fault> {
    let done = kit::change(ctx, STORE, move |store| {
        if !store.is_object() {
            *store = json!({});
        }
        let mut all = array(&store[list]).to_vec();
        work(&mut all);
        store[list] = json!(all);
        Ok(())
    });
    Ok(done.await?)
}

async fn save_command(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let values = &payload["formValues"];
    let (title, command) = (ui::clean_line(text(values, "title"), 200), text(values, "command").trim().to_owned());
    let mut errors = vec![];
    if title.is_empty() {
        errors.push(("title", "Enter a title".to_owned()));
    }
    if command.is_empty() {
        errors.push(("command", "Choose an application or enter a command".to_owned()));
    } else if command.chars().any(char::is_control) || command.len() > 4000 {
        errors.push(("command", "Enter one line of at most 4000 characters".to_owned()));
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    let mut raw = [0u8; 12];
    getrandom::fill(&mut raw).map_err(|_| "The system gave no random number")?;
    let new = raw.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let known = text(&screen["command"], "id").to_owned();
    let shown = title.clone();
    change(ctx, "commands", move |commands| {
        let entry = json!({"id": if known.is_empty() { &new } else { &known }, "title": title, "command": command});
        match commands.iter_mut().find(|command| !known.is_empty() && command["id"] == known) {
            Some(old) => *old = entry,
            None => commands.push(entry),
        }
    })
    .await?;
    Ok(After::Done("Launch Command Saved".into(), shown))
}

fn project_list(screen: &Value, view: &mut View) -> Page {
    let (all, commands) = (array(&screen["projects"]), array(&screen["commands"]));
    let setup = view.action("Open Settings", "push", json!({"kind": "settings"}));
    let again = kit::refresh(view);
    let fits: Vec<&Value> = all.iter().filter(|project| kit::matches(text(screen, "query"), &[text(project, "name")])).collect();
    let rows: Vec<Value> = fits.iter().take(ROWS).map(|project| {
        let path = text(project, "path");
        let mut ids: Vec<String> = commands.iter().map(|command| view.action(&format!("Open with {}", text(command, "title")), "launch", json!({"path": path, "command": command}))).collect();
        if let Some(site) = project["site"].as_str() {
            ids.extend(PAGES.iter().map(|(title, tail)| view.action(title, "open", format!("{site}{tail}"))));
        }
        ids.push(view.action(SHOW, "reveal", path));
        ids.push(kit::copy(view, "Copy Path to Clipboard", path, "Copied to clipboard"));
        ids.push(view.action("Open With", "push", json!({"kind": "apps", "path": path, "server": true, "query": ""})));
        ids.extend([setup.clone(), again.clone()]);
        Row { id: path, title: text(project, "name"), subtitle: text(project, "parent"), actions: ids, ..Row::default() }.build()
    }).collect();
    let mut children = vec![];
    let missing: Vec<Value> = strings(&screen["missing"]).iter().map(|folder| {
        let id = format!("missing-{folder}");
        Row { id: &id, title: "Folder Not Found", subtitle: folder, icon: kit::icon("warning", "orange"), actions: vec![setup.clone(), again.clone()], ..Row::default() }.build()
    }).collect();
    if rows.is_empty() && !all.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Projects Found", "No project has these words in its name.", &[again]));
    } else if rows.is_empty() && missing.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Projects Found", "Add a Containing Directory in the settings: the folder that holds your projects.", &[setup, again]));
    } else if !rows.is_empty() {
        children.push(ui::section(&heading("Projects", rows.len(), fits.len()), rows));
    }
    if !missing.is_empty() {
        children.push(ui::section("Containing Directories", missing));
    }
    Page::new("Launch Repo", kit::list(children, kit::searchable(screen, json!({"searchBarPlaceholder": "Search projects"}))))
}

fn settings(screen: &Value, view: &mut View) -> Page {
    let mut folders: Vec<Value> = strings(&screen["folders"]).iter().map(|folder| {
        let ids = vec![view.action(SHOW, "reveal", folder.as_str()), kit::danger(view, "Remove Directory", "remove-folder", folder.as_str())];
        Row { id: folder, title: folder, icon: kit::icon("folder", "blue"), actions: ids, ..Row::default() }.build()
    }).collect();
    let add = view.action("New Containing Directory", "push", json!({"kind": "folder"}));
    folders.push(Row { id: "new-folder", title: "New Containing Directory", icon: kit::icon("plus", "green"), actions: vec![add], ..Row::default() }.build());
    let mut commands: Vec<Value> = array(&screen["commands"]).iter().map(|command| {
        let (id, title) = (text(command, "id"), text(command, "title"));
        let mut ids = vec![view.action(&format!("Edit {title}"), "push", json!({"kind": "command", "command": command}))];
        for (label, way) in [("Move to Top", "top"), ("Move Up", "up"), ("Move Down", "down"), ("Move to Bottom", "bottom")] {
            ids.push(view.action(label, "move", json!({"id": id, "way": way})));
        }
        ids.push(kit::danger(view, &format!("Remove {title}"), "remove-command", json!({"id": id, "title": title})));
        Row { id, title, subtitle: text(command, "command"), actions: ids, ..Row::default() }.build()
    }).collect();
    let add = view.action("New Launch Command", "push", json!({"kind": "command"}));
    commands.push(Row { id: "new-command", title: "New Launch Command", icon: kit::icon("plus", "green"), actions: vec![add], ..Row::default() }.build());
    let children = vec![ui::section("Containing Directories – folders with your projects", folders), ui::section("Launch Commands – what opens a project", commands)];
    Page::new("Launch Repo: Settings", kit::list(children, json!({"searchBarPlaceholder": "Search settings"})))
}

fn command_form(screen: &Value, view: &mut View) -> Page {
    let old = &screen["command"];
    let filled = &screen["filled"];
    let now = |key: &str| if filled.is_object() { text(filled, key).to_owned() } else { text(old, key).to_owned() };
    let mut options = vec![json!(["", "None"])];
    options.extend(array(&screen["apps"]).iter().map(|app| json!([value_of(app), app["name"]])));
    let known = now("command");
    let app = if filled.is_object() { now("app") } else { known.clone() };
    let app = if options.iter().any(|option| option[0] == app) { app } else { String::new() };
    let fields = vec![
        kit::describe(if old.is_object() { "Edit Launch Command" } else { "New Launch Command" }, "Choose an application that opens your projects, such as your code editor, or enter a command that runs in the folder of the project."),
        kit::field("Dropdown", "app", "Application", screen, json!(app), json!({"options": options, "value": app, "actionId": kit::live(view, "app")})),
        ui::node("Form.Separator", json!({}), vec![]),
        kit::field("TextField", "title", "Title", screen, json!(now("title")), json!({"placeholder": "PyCharm", "value": now("title")})),
        kit::field("TextField", "command", "Raw Command", screen, json!(known), json!({"placeholder": "pycharm .", "value": known})),
    ];
    let submit = view.submit("Save Launch Command", "save-command", Value::Null);
    Page::new(if old.is_object() { "Edit Launch Command" } else { "New Launch Command" }, kit::form(fields, vec![submit]))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Repos(Setup::new(command, op, payload, state)), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_move_within_the_list() {
        let order = |id: &str, way: &str| {
            let mut all: Vec<Value> = ["a", "b", "c"].iter().map(|id| json!({"id": id})).collect();
            moved(&mut all, id, way);
            all.iter().map(|c| text(c, "id").to_owned()).collect::<String>()
        };
        assert_eq!([order("a", "up"), order("c", "top"), order("b", "up"), order("a", "down")], ["abc", "cab", "bac", "bac"]);
        assert_eq!([order("c", "down"), order("a", "bottom"), order("x", "top")], ["abc", "bca", "abc"]);
    }

    #[test]
    fn projects_are_folders_only() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("Проект")).unwrap();
        std::fs::write(root.path().join("file"), "").unwrap();
        let folder = root.path().to_string_lossy().into_owned();
        let found = projects(&[folder.clone(), format!("{folder}/none")]);
        assert_eq!((array(&found["projects"]).len(), &found["projects"][0]["name"], array(&found["missing"]).len()), (1, &json!("Проект"), 1));
    }

    #[test]
    fn applications_are_named_by_bundle_or_path() {
        assert_eq!(value_of(&json!({"bundleId": "dev.zed.Zed", "path": "/x"})), "bundleId:dev.zed.Zed");
        assert_eq!(value_of(&json!({"path": "/x"})), "appPath:/x");
    }
}
