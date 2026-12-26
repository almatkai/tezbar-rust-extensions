//! Ideate: makes a project folder from a saved preset, runs its command there and opens the
//! folder in the preset's application.
use crate::kit::{self, After, App, Fault, Page, Row, View};
use crate::shell;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "presets";
/// The command of a preset may install packages. The commands of the manifest allow a little more.
const SECONDS: u64 = 240;

struct Ideate {
    command: String,
}

/// The installed applications as (path, name), sorted by name.
async fn applications(ctx: &ExtensionContext) -> Result<Vec<(String, String)>, Fault> {
    let reply = ctx.host("host.apps.list", json!({})).await?;
    let mut found: Vec<(String, String)> = kit::array(&reply)
        .iter()
        .map(|app| (ui::text(app, "path").to_owned(), ui::clean_line(ui::text(app, "name"), 200)))
        .filter(|(path, name)| !path.is_empty() && !name.is_empty())
        .collect();
    // An entry of the Microsoft Store has no file to hand a folder to, so ordinary ones come first.
    found.sort_by_key(|(path, name)| (path.starts_with("shell:"), name.to_lowercase()));
    found.dedup();
    Ok(found)
}

/// The path of the preset's application now. After an update it may have moved.
fn current(apps: &[(String, String)], preset: &Value) -> Option<String> {
    let (path, name) = (ui::text(preset, "app"), ui::text(preset, "appName"));
    let same = apps.iter().find(|(p, _)| p == path).or_else(|| apps.iter().find(|(_, n)| n.eq_ignore_ascii_case(name)));
    same.map(|(path, _)| path.clone())
}

/// The folder below `base`. A project name cannot lead out of it.
fn inside(base: &Path, name: &str) -> Result<PathBuf, String> {
    let mut path = base.to_owned();
    let mut depth = 0;
    for part in name.split(|c| c == '/' || (cfg!(windows) && c == '\\')).map(str::trim).filter(|part| !part.is_empty()) {
        if matches!(part, "." | "..") || part.chars().any(|c| c.is_control() || (cfg!(windows) && "<>:\"|?*".contains(c))) || (cfg!(windows) && part.ends_with('.')) {
            return Err(format!("“{}” cannot be part of a folder name", ui::clean_line(part, 80)));
        }
        path.push(part);
        depth += 1;
    }
    if depth == 0 { Err("Project name is required".into()) } else { Ok(path) }
}

fn presets(screen: &Value) -> &[Value] {
    kit::array(&screen["presets"])
}

fn named<'a>(all: &'a [Value], name: &str) -> Option<&'a Value> {
    all.iter().find(|preset| preset["name"] == *name)
}

fn command_of(preset: &Value) -> String {
    let command = ui::clean_line(ui::text(preset, "command"), 2000);
    if command.is_empty() { "No command".into() } else { command }
}

impl Ideate {
    async fn create(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let chosen = kit::given(payload, "preset").to_owned();
        screen["preset"] = json!(chosen);
        let store = kit::saved(ctx, STORE).await?;
        let Some(preset) = named(kit::array(&store["presets"]), &chosen).cloned() else {
            return Err(kit::invalid(screen, payload, &[("preset", "Choose a preset".into())]));
        };
        let base = shell::expand(ui::text(&preset, "path"));
        let folder = match inside(&base, kit::given(payload, "projectName")) {
            Ok(folder) => folder,
            Err(error) => return Err(kit::invalid(screen, payload, &[("projectName", error)])),
        };
        if !base.is_absolute() {
            return Err(Fault::titled("Project Not Created", "The folder of this preset is not a full path. Edit the preset."));
        }
        // Looked up before anything is made, so that a missing application leaves no half project.
        let app = current(&applications(ctx).await?, &preset)
            .ok_or_else(|| Fault::titled("Project Not Created", format!("{} is not installed any more. Edit the preset.", ui::text(&preset, "appName"))))?;
        let at = folder.display().to_string();
        tokio::fs::create_dir_all(&folder).await.map_err(|error| Fault::titled("Project Not Created", format!("{at}: {error}")))?;
        let command = ui::text(&preset, "command").trim();
        if !command.is_empty() {
            shell::run(command, &folder, SECONDS).await.map_err(|error| Fault::titled("The Folder Exists, but Is Not Ready", error))?;
        }
        let reply = ctx.host("host.shell.openWithApp", json!({"path": at, "appPath": app})).await;
        reply.and_then(|reply| ui::checked(reply, "The application did not open")).map_err(|error| Fault::titled("The Project Is Ready, but Did Not Open", error))?;
        *screen = json!({"kind": "finished", "title": "Project Created", "text": at, "again": "Create Another Project"});
        kit::said("Project Created", at)
    }

    /// Adds a preset, or replaces the one that was called `before`.
    async fn keep(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let before = screen["before"].as_str().map(str::to_owned);
        let (name, folder) = (ui::clean_line(kit::given(payload, "name"), 200), kit::chosen(payload, "path"));
        let (app, command) = (kit::given(payload, "ideApp").to_owned(), ui::bounded(kit::given(payload, "command"), 4000));
        let known = kit::array(&screen["apps"]).iter().find(|one| one[0] == *app).cloned();
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Preset name is required".to_owned()));
        }
        if folder.trim().is_empty() {
            errors.push(("path", "Choose a folder".to_owned()));
        }
        if known.is_none() {
            errors.push(("ideApp", "Choose an application".to_owned()));
        }
        let store = kit::saved(ctx, STORE).await?;
        if before.as_deref() != Some(&name) && named(kit::array(&store["presets"]), &name).is_some() {
            errors.push(("name", "Preset name already exists".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let title = known.map(|one| one[1].clone()).unwrap_or_default();
        let preset = json!({"name": name, "path": folder, "app": app, "appName": title, "command": command});
        kit::change(ctx, STORE, move |store| {
            if !store["presets"].is_array() {
                store["presets"] = json!([]);
            }
            let Some(all) = store["presets"].as_array_mut() else { return Err("The saved presets are damaged".into()) };
            let place = before.and_then(|old| all.iter().position(|one| one["name"] == *old));
            match place {
                Some(at) => all[at] = preset,
                None => all.push(preset),
            }
            Ok(())
        })
        .await?;
        if screen["first"] != true {
            return kit::done("Preset Saved", name);
        }
        *screen = json!({"kind": "finished", "title": "Preset Saved", "text": name, "again": "Add Another Preset"});
        kit::said("Preset Saved", name)
    }

    fn preset_form(&self, screen: &Value, view: &mut View) -> Page {
        let old = &screen["preset"];
        let apps: Vec<Value> = kit::array(&screen["apps"]).to_vec();
        let first = apps.first().map(|one| one[0].clone()).unwrap_or(json!(""));
        let app = if old["app"].is_string() { old["app"].clone() } else { first };
        let folder = if ui::text(old, "path").is_empty() { json!([]) } else { json!([old["path"]]) };
        let actions = vec![view.submit("Save", "keep", Value::Null)];
        let fields = vec![
            kit::field("TextField", "name", "Preset Name", screen, json!(ui::text(old, "name")), json!({})),
            kit::field("FilePicker", "path", "Project Base Folder", screen, folder, json!({"allowMultipleSelection": false, "canChooseFiles": false, "canChooseDirectories": true})),
            kit::field("Dropdown", "ideApp", "Application", screen, app, json!({"options": apps})),
            kit::field("TextField", "command", "Initialization Command (Optional)", screen, json!(ui::text(old, "command")), json!({"placeholder": "Example: git init"})),
        ];
        Page::new(if old.is_object() { "Edit Preset" } else { "Add Preset" }, kit::form(fields, actions))
    }
}

impl App for Ideate {
    fn home(&self, _: &Value) -> Value {
        match self.command.as_str() {
            "add-init-preset" => json!({"kind": "preset", "first": true}),
            "manage-presets" => kit::listing("presets", json!({})),
            _ => json!({"kind": "create"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "preset" {
            let apps = applications(ctx).await?;
            // The application of an old preset may have moved.
            if let Some(path) = screen["preset"].is_object().then(|| current(&apps, &screen["preset"])).flatten() {
                screen["preset"]["app"] = json!(path);
            }
            screen["apps"] = json!(apps);
            return Ok(());
        }
        let store = kit::saved(ctx, STORE).await?;
        let all: Vec<&Value> = kit::array(&store["presets"]).iter().filter(|preset| !ui::text(preset, "name").is_empty()).collect();
        screen["presets"] = json!(all);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match ui::text(screen, "kind") {
            "finished" => kit::finished_page(ui::text(screen, "title"), ui::text(screen, "text"), ui::text(screen, "again"), view, |_| vec![]),
            "preset" => self.preset_form(screen, view),
            "presets" => {
                let (rows, hidden) = kit::window(screen, presets(screen).iter(), |preset| format!("{} {} {}", ui::text(preset, "name"), ui::text(preset, "command"), ui::text(preset, "path")));
                let mut children = vec![];
                for preset in rows {
                    let name = ui::text(preset, "name");
                    let actions = vec![
                        view.action("Edit Preset", "push", json!({"kind": "preset", "before": name, "preset": preset})),
                        kit::danger(view, "Delete Preset", "delete", name),
                        view.action("Add Preset", "push", json!({"kind": "preset"})),
                    ];
                    let path = shell::expand(ui::text(preset, "path")).display().to_string();
                    children.push(Row { id: name, title: name, subtitle: &command_of(preset), icon: json!("📁"), accessories: vec![kit::note(path)], actions }.build());
                }
                if children.is_empty() {
                    let add = view.action("Add Preset", "push", json!({"kind": "preset"}));
                    children.push(kit::nothing(screen, "No Presets Yet", "Add your first preset to get started.", &[add]));
                }
                Page::new("Manage Presets", kit::searchable(screen, "Search presets", hidden, children))
            }
            _ => {
                let all = presets(screen);
                let Some(first) = all.first() else {
                    let add = view.action("Add Preset", "push", json!({"kind": "preset"}));
                    let refresh = kit::refresh(view);
                    let text = "# No Presets Yet\n\nA preset holds the folder, the command and the application of a new project. Add one first.";
                    return Page::new("Create Project", kit::detail(text, vec![], vec![add, refresh]));
                };
                let chosen = named(all, ui::text(screen, "preset")).unwrap_or(first);
                let options: Vec<Value> = all.iter().map(|one| json!([one["name"], one["name"]])).collect();
                let details = format!("Path: {}\nCommand: {}\nApplication: {}", shell::expand(ui::text(chosen, "path")).display(), command_of(chosen), ui::text(chosen, "appName"));
                let submit = view.submit("Create Project", "create", Value::Null);
                let mut menu = kit::field("Dropdown", "preset", "Preset", screen, chosen["name"].clone(), json!({"value": chosen["name"], "actionId": kit::live(view, "choose"), "options": options}));
                menu["props"]["defaultValue"] = chosen["name"].clone();
                let fields = vec![kit::field("TextField", "projectName", "Project Name", screen, json!(""), json!({})), menu, kit::describe("Preset Details", &details)];
                Page::new("Create Project", kit::form(fields, vec![submit]))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "choose" => {
                screen["preset"] = json!(kit::given(payload, "value"));
                Ok(After::Redraw)
            }
            "create" => self.create(ctx, payload, screen).await,
            "keep" => self.keep(ctx, payload, screen).await,
            "delete" => {
                let name = data.as_str().unwrap_or_default().to_owned();
                if !kit::confirm(ctx, "Delete This Preset?", &format!("The preset “{name}” is removed. Projects made with it stay."), "Delete").await? {
                    return Ok(After::Stay);
                }
                let gone = name.clone();
                kit::change(ctx, STORE, move |store| {
                    if let Some(all) = store["presets"].as_array_mut() {
                        all.retain(|one| one["name"] != *gone);
                    }
                    Ok(())
                })
                .await?;
                kit::changed("Preset Deleted", name)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Ideate { command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_stays_inside_its_folder() {
        let base = Path::new("base");
        assert_eq!(inside(base, " Мой проект 🚀 "), Ok(base.join("Мой проект 🚀")));
        assert_eq!(inside(base, "a/b"), Ok(base.join("a").join("b")));
        assert_eq!(inside(base, "/etc"), Ok(base.join("etc")));
        for bad in ["", " ", "/", "..", "a/../b", ".", "a\u{0}b"] {
            assert!(inside(base, bad).is_err(), "{bad:?}");
        }
        if cfg!(windows) {
            assert!(inside(base, "C:\\x").is_err() && inside(base, "a.").is_err());
        }
    }

    #[test]
    fn an_application_is_found_again() {
        let apps = [("/srv/New.app".to_owned(), "Editor".to_owned())];
        assert_eq!(current(&apps, &json!({"app": "/srv/Old.app", "appName": "editor"})).as_deref(), Some("/srv/New.app"));
        assert_eq!(current(&apps, &json!({"app": "/srv/Old.app", "appName": "Other"})), None);
    }
}
