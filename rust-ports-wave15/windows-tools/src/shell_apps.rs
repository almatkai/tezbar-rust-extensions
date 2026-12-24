//! Shell Apps: named commands that open in a terminal window of their own.
use crate::{
    detached::{command_line, Launch},
    kit, places,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "Shell Apps";
const STORE: &str = "shell-apps";
const TERMINALS: [(&str, &str); 4] =
    [("powershell", "PowerShell"), ("powershell7", "PowerShell 7"), ("cmd", "Command Prompt"), ("wt", "Windows Terminal")];
const ICONS: [&str; 13] =
    ["Terminal", "Window", "AppWindow", "Code", "Bolt", "Rocket", "Hammer", "Gear", "Star", "Monitor", "Globe", "Folder", "MagnifyingGlass"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct App {
    id: String,
    name: String,
    command: String,
    terminal: String,
    working_directory: String,
    keep_open: bool,
    run_as_admin: bool,
    icon: String,
    created_at: i64,
    updated_at: i64,
}

fn label(terminal: &str) -> &'static str {
    TERMINALS.iter().find(|(id, _)| *id == terminal).map_or("PowerShell", |(_, name)| name)
}

// ------------------------------------------------------------------ the list on disk

fn apps(store: &Value) -> Vec<App> {
    serde_json::from_value(store["apps"].clone()).unwrap_or_default()
}

async fn read(ctx: &ExtensionContext) -> Result<Vec<App>, String> {
    Ok(apps(&sdk::read_store(ctx, STORE).await?))
}

/// Changes the list as one step, so two quick changes cannot undo each other.
async fn change(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<App>) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        if !store["apps"].is_null() && serde_json::from_value::<Vec<App>>(store["apps"].clone()).is_err() {
            return Err("The saved shell apps are damaged, so nothing was changed".into());
        }
        let mut list = apps(store);
        work(&mut list)?;
        store["apps"] = json!(list);
        Ok(())
    })
    .await
    .map(|_| ())
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn save(list: &mut Vec<App>, app: App) -> Result<(), String> {
    if let Some(other) = list.iter().find(|other| other.id != app.id && same_name(&other.name, &app.name)) {
        return Err(format!("A shell app named {} already exists. Choose another name.", other.name));
    }
    match list.iter_mut().find(|other| other.id == app.id) {
        Some(old) => *old = App { created_at: old.created_at, ..app },
        None => list.push(app),
    }
    Ok(())
}

fn copy_name(list: &[App], name: &str) -> String {
    let base = format!("{name} Copy");
    let free = |wanted: &String| !list.iter().any(|app| same_name(&app.name, wanted));
    let numbered = (2..).map(|n| format!("{base} {n}"));
    [base.clone()].into_iter().chain(numbered).find(free).unwrap_or_default()
}

fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

// ------------------------------------------------------------------ starting

fn ps_quote(text: &str) -> String {
    // PowerShell also ends a text at the typographic forms of the quote.
    let text: String = text.chars().flat_map(|c| if "'‘’‚‛".contains(c) { vec![c, c] } else { vec![c] }).collect();
    format!("'{text}'")
}

fn shell(app: &App, program: PathBuf) -> Launch {
    let folder = app.working_directory.as_str();
    let mut script = if folder.is_empty() { String::new() } else { format!("Set-Location -LiteralPath {}; ", ps_quote(folder)) };
    script.push_str(&app.command);
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut arguments = vec!["-NoLogo".to_owned()];
    arguments.extend(app.keep_open.then(|| "-NoExit".to_owned()));
    arguments.extend(["-EncodedCommand".to_owned(), STANDARD.encode(bytes)]);
    Launch::new(&program, &arguments)
}

fn prompt(app: &App) -> Launch {
    let folder = app.working_directory.as_str();
    // A program with administrator rights always starts in System32, and the Command Prompt cannot
    // start in a network folder. `pushd` works for both.
    let elsewhere = !folder.is_empty() && (app.run_as_admin || folder.starts_with(r"\\"));
    let line = if elsewhere { format!("pushd \"{folder}\" && {}", app.command) } else { app.command.clone() };
    let mut launch = Launch::new::<&str>(&places::system_program("cmd.exe"), &[]);
    // With /s the outer quotes go and the rest stays exactly as typed.
    launch.line = format!("/s /{} \"{line}\"", if app.keep_open { "k" } else { "c" });
    if !elsewhere && !folder.is_empty() {
        launch.folder = Some(folder.into());
    }
    launch
}

fn powershell() -> PathBuf {
    places::system_program(r"WindowsPowerShell\v1.0\powershell.exe")
}

fn powershell7() -> Option<PathBuf> {
    let installed = places::program_files().map(|folder| folder.join("PowerShell").join("7").join("pwsh.exe"));
    installed.into_iter().find(|path| path.is_file()).or_else(|| places::program("pwsh.exe"))
}

/// How to start an app. Without Windows Terminal, PowerShell takes its place.
fn plan(app: &App) -> Result<Launch, String> {
    let mut launch = match (app.terminal.as_str(), places::program("wt.exe")) {
        ("cmd", _) => prompt(app),
        ("powershell7", _) => {
            shell(app, powershell7().ok_or("PowerShell 7 is not installed. Edit the shell app and choose another terminal.")?)
        }
        ("wt", Some(terminal)) => {
            let inner = shell(app, powershell());
            // Windows Terminal reads `;` as "next command" unless a backslash precedes it.
            let safe = |text: &str| text.replace(';', "\\;");
            let mut arguments = vec!["new-tab".to_owned(), "--title".into(), safe(&app.name)];
            if !app.working_directory.is_empty() {
                arguments.extend(["-d".into(), safe(&app.working_directory)]);
            }
            arguments.push(powershell().to_string_lossy().into_owned());
            let line = format!("{} {}", command_line(&arguments), inner.line);
            Launch { program: terminal, line, ..Launch::default() }
        }
        _ => shell(app, powershell()),
    };
    launch.console = true;
    Ok(launch)
}

async fn start(app: &App) -> Result<(), String> {
    if !app.working_directory.is_empty() && !Path::new(&app.working_directory).is_dir() {
        return Err(format!("The working directory {} does not exist", app.working_directory));
    }
    let launch = plan(app)?;
    if app.run_as_admin {
        return launch.elevated(None).await.map(|_| ());
    }
    launch.start().await
}

// ------------------------------------------------------------------ screens

async fn list(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let all = read(ctx).await?;
    state["screen"] = json!("list");
    let query = ui::text(state, "query").to_owned();
    let mut view = View::default();
    let fits = |app: &&App| kit::matches(&query, &format!("{} {} {}", app.name, app.command, label(&app.terminal)));
    let found: Vec<&App> = all.iter().filter(fits).collect();
    let limit = kit::shown(state);
    let mut rows = vec![];
    for app in found.iter().take(limit) {
        let id = app.id.as_str();
        let actions = vec![
            view.action("Launch", "launch", id),
            view.action("Edit", "edit", id),
            view.action("Duplicate", "duplicate", id),
            view.action("Copy Command", "copy", app.command.as_str()),
            view.action("Create Shell App", "create", Value::Null),
            view.action("Delete", "delete", id),
        ];
        let icon = if ICONS.contains(&app.icon.as_str()) { &app.icon } else { "Terminal" };
        let rights = if app.run_as_admin { "Administrator" } else { "" };
        rows.push(kit::row(id, &app.name, &ui::clean_line(&app.command, 300), icon, &[rights, label(&app.terminal)], actions));
    }
    if rows.is_empty() {
        let actions = [view.action("Create Shell App", "create", Value::Null)];
        let (title, detail) = if all.is_empty() { ("No shell apps yet", "Give a command a name and start it from here.") } else { ("Nothing found", "No shell app fits this search.") };
        rows.push(kit::nothing(title, detail, &actions));
    }
    Ok(view.finish(state, TITLE, kit::list("Search shell apps", rows, found.len() > limit)))
}

fn field(kind: &str, id: &str, title: &str, value: Value, more: Value) -> Value {
    let mut props = json!({"id": id, "title": title, "defaultValue": value});
    for (key, extra) in more.as_object().into_iter().flatten() {
        props[key] = extra.clone();
    }
    let options = props["options"].take();
    let options = options.as_array().into_iter().flatten().map(|o| ui::node("Form.Dropdown.Item", json!({"value": o[0], "title": o[1]}), vec![]));
    ui::node(kind, props, options.collect())
}

fn form(payload: &Value, state: &mut Value, app: Option<&App>, back: bool) -> Value {
    state["screen"] = json!("form");
    let usual = App {
        terminal: Some(ui::text(&payload["preferences"], "defaultTerminal")).filter(|t| TERMINALS.iter().any(|(id, _)| id == t)).unwrap_or("powershell").into(),
        keep_open: kit::switch(payload, "defaultKeepOpen", true),
        icon: "Terminal".into(),
        ..App::default()
    };
    let shown = app.unwrap_or(&usual);
    let mut view = View::default();
    let actions = [view.submit(if app.is_some() { "Save Changes" } else { "Create Shell App" }, "save", shown.id.as_str())];
    let icons: Vec<_> = ICONS.iter().map(|icon| [icon, icon]).collect();
    let fields = vec![
        field("Form.TextField", "name", "Name", json!(shown.name), json!({"placeholder": "My App", "required": true})),
        field("Form.TextField", "command", "Command", json!(shown.command), json!({"placeholder": "npm run build", "required": true})),
        field("Form.Dropdown", "terminal", "Terminal", json!(shown.terminal), json!({"options": TERMINALS})),
        field("Form.Dropdown", "icon", "Icon", json!(shown.icon), json!({"options": icons})),
        field("Form.TextField", "workingDirectory", "Working Directory", json!(shown.working_directory), json!({"placeholder": r"C:\Users\you (optional)"})),
        field("Form.Checkbox", "keepOpen", "Window", json!(shown.keep_open), json!({"label": "Keep the window open after the command ends"})),
        field("Form.Checkbox", "runAsAdmin", "Rights", json!(shown.run_as_admin), json!({"label": "Run as administrator (Windows asks each time)"})),
    ];
    let mut root = ui::node("Form", json!({"actionIds": actions}), fields);
    if back {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, if app.is_some() { "Edit Shell App" } else { "Create Shell App" }, root)
}

/// The app that a filled form describes.
fn filled(form: &Value, id: String) -> Result<App, String> {
    let text = |key: &str| ui::text(form, key).trim().to_owned();
    let app = App {
        id,
        name: ui::clean_line(ui::text(form, "name"), 200),
        command: text("command"),
        terminal: text("terminal"),
        working_directory: places::expand(text("workingDirectory").trim_matches('"')),
        keep_open: form["keepOpen"] == true,
        run_as_admin: form["runAsAdmin"] == true,
        icon: text("icon"),
        created_at: chrono::Utc::now().timestamp_millis(),
        updated_at: chrono::Utc::now().timestamp_millis(),
    };
    if app.name.is_empty() {
        return Err("Enter a name".into());
    }
    if app.command.is_empty() {
        return Err("Enter a command".into());
    }
    if app.command.chars().any(char::is_control) {
        return Err("The command has to be a single line".into());
    }
    if app.command.encode_utf16().count() > 7000 {
        return Err("The command is too long. Put it in a script file and start that.".into());
    }
    if !TERMINALS.iter().any(|(id, _)| *id == app.terminal) {
        return Err("Choose a terminal".into());
    }
    let folder = Path::new(&app.working_directory);
    if !app.working_directory.is_empty() && !(folder.is_absolute() && folder.is_dir()) {
        return Err(format!("The working directory {} does not exist", app.working_directory));
    }
    Ok(app)
}

async fn act(ctx: &ExtensionContext, verb: &str, data: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match verb {
        "copy" => return ui::copy_text(ctx, data, "Command copied").await,
        "create" => return Ok(form(payload, state, None, true)),
        "save" => {
            let id = if data.is_empty() { new_id()? } else { data.to_owned() };
            let app = filled(&payload["formValues"], id)?;
            change(ctx, move |list| save(list, app)).await?;
            state["query"] = json!("");
            let text = if data.is_empty() { "Shell app created" } else { "Shell app updated" };
            return Ok(kit::with_notice(list(ctx, state).await?, text, true));
        }
        "back" => {
            state["query"] = json!("");
            return list(ctx, state).await;
        }
        _ => {}
    }
    let Some(app) = read(ctx).await?.into_iter().find(|app| app.id == data) else {
        return Ok(kit::with_notice(list(ctx, state).await?, "This shell app no longer exists", false));
    };
    match verb {
        "launch" => kit::start_hidden(ctx, start(&app), &format!("Launched {}", app.name)).await,
        "edit" => Ok(form(payload, state, Some(&app), true)),
        "duplicate" => {
            let id = new_id()?;
            change(ctx, move |list| {
                let now = chrono::Utc::now().timestamp_millis();
                list.push(App { id, name: copy_name(list, &app.name), created_at: now, updated_at: now, ..app });
                Ok(())
            })
            .await?;
            Ok(kit::with_notice(list(ctx, state).await?, "Shell app duplicated", true))
        }
        "delete" => {
            if !kit::confirm(ctx, &format!("Delete {}?", app.name), "The shell app is removed. Nothing else changes.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, move |list| {
                list.retain(|other| other.id != app.id);
                Ok(())
            })
            .await?;
            Ok(kit::with_notice(list(ctx, state).await?, "Shell app deleted", true))
        }
        _ => list(ctx, state).await,
    }
}

/// The command was opened with the name of an app: start it at once.
async fn by_name(ctx: &ExtensionContext, name: &str, state: &mut Value) -> CoreResult {
    let app = read(ctx).await?.into_iter().find(|app| same_name(&app.name, name));
    let (text, success) = match app {
        None => (format!("There is no shell app named {}", ui::clean_line(name, 200)), false),
        Some(app) => match kit::start_hidden(ctx, start(&app), "").await {
            Ok(_) => (format!("Launched {}", app.name), true),
            Err(reason) => (format!("{} did not start: {reason}", app.name), false),
        },
    };
    Ok(kit::with_notice(list(ctx, state).await?, &text, success))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({});
            let name = ui::text(&payload["argumentValues"], "app").trim();
            if command == "create-app" {
                Ok(form(payload, state, None, false))
            } else if name.is_empty() {
                list(ctx, state).await
            } else {
                by_name(ctx, name, state).await
            }
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, &verb, data.as_str().unwrap_or_default(), payload, state).await,
            None => Ok(sdk::unchanged()),
        },
        _ if state["screen"] == "list" && kit::moved(op, payload, state) => list(ctx, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(terminal: &str) -> App {
        App { name: "Сборка; 1".into(), command: "echo \"a & b\"".into(), terminal: terminal.into(), keep_open: true, ..App::default() }
    }

    fn script(line: &str) -> String {
        let bytes = STANDARD.decode(line.rsplit(' ').next().unwrap()).unwrap();
        String::from_utf16(&bytes.chunks(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn powershell_gets_the_command_unchanged() {
        let mut app = app("powershell");
        let launch = plan(&app).unwrap();
        assert!(launch.line.starts_with("-NoLogo -NoExit -EncodedCommand ") && launch.console);
        assert_eq!(script(&launch.line), "echo \"a & b\"");
        app.keep_open = false;
        app.working_directory = r"C:\It's ’ж’".into();
        let launch = plan(&app).unwrap();
        assert!(!launch.line.contains("-NoExit"));
        assert_eq!(script(&launch.line), "Set-Location -LiteralPath 'C:\\It''s ’’ж’’'; echo \"a & b\"");
    }

    #[test]
    fn the_command_prompt_gets_the_command_unchanged() {
        let mut app = app("cmd");
        assert_eq!(plan(&app).unwrap().line, "/s /k \"echo \"a & b\"\"");
        app.working_directory = r"C:\a b".into();
        let launch = plan(&app).unwrap();
        assert_eq!((launch.folder, launch.line.contains("pushd")), (Some(r"C:\a b".into()), false));
        (app.run_as_admin, app.keep_open) = (true, false);
        let launch = plan(&app).unwrap();
        assert_eq!((launch.folder, launch.line.as_str()), (None, "/s /c \"pushd \"C:\\a b\" && echo \"a & b\"\""));
    }

    #[test]
    fn names_stay_unique() {
        let one = App { id: "1".into(), name: "Дом".into(), created_at: 5, ..App::default() };
        let mut list = vec![];
        save(&mut list, one.clone()).unwrap();
        assert!(save(&mut list, App { id: "2".into(), name: "ДОМ".into(), ..App::default() }).is_err_and(|e| e.contains("already exists")));
        save(&mut list, App { name: "дом".into(), created_at: 9, ..one }).unwrap();
        assert_eq!((list.len(), list[0].created_at, list[0].name.as_str()), (1, 5, "дом"));
        assert_eq!(copy_name(&list, "x"), "x Copy");
        list.push(App { name: "X copy".into(), ..App::default() });
        list.push(App { name: "x Copy 2".into(), ..App::default() });
        assert_eq!(copy_name(&list, "x"), "x Copy 3");
    }

    #[test]
    fn a_form_is_checked() {
        let good = json!({"name": " A\nb ", "command": " dir ", "terminal": "cmd", "icon": "Star", "keepOpen": true});
        let app = filled(&good, "7".into()).unwrap();
        assert_eq!((app.name.as_str(), app.command.as_str(), app.keep_open, app.run_as_admin), ("A b", "dir", true, false));
        for (key, value) in [("name", json!(" ")), ("command", json!("")), ("command", json!("a\nb")), ("terminal", json!("bash")), ("workingDirectory", json!("nowhere")), ("command", json!("ж".repeat(8000)))] {
            let mut wrong = good.clone();
            wrong[key] = value;
            assert!(filled(&wrong, "7".into()).is_err(), "{key}");
        }
    }
}
