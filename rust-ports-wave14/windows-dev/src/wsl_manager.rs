//! Linux distributions of the Windows Subsystem for Linux, and the projects inside them.
use crate::detached::Launch;
use crate::process::Call;
use crate::{kit, places};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "editor";

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
struct Distro {
    name: String,
    version: String,
    usual: bool,
    running: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
struct Project {
    distro: String,
    path: String,
}

fn wsl() -> Result<PathBuf, String> {
    places::program("wsl").ok_or_else(|| "WSL was not found. Turn on the Windows Subsystem for Linux first.".into())
}

fn is_name(name: &str) -> bool {
    let good = |c: char| c.is_alphanumeric() || "._-+".contains(c);
    (1..=128).contains(&name.len()) && !name.starts_with('-') && name.chars().all(good)
}

async fn run(args: &[&str], seconds: u64) -> Result<String, String> {
    let done = Call::new(&wsl()?, args).variable("WSL_UTF8", "1").seconds(seconds).run().await?;
    if done.success { Ok(done.text()) } else { Err(format!("WSL: {}", done.reason())) }
}

/// Runs a script inside a distribution. It goes in as input, so nothing in it meets the rules
/// for Windows arguments.
async fn inside(distro: &str, script: &str) -> Result<String, String> {
    let call = Call::new(&wsl()?, ["-d", distro, "-e", "sh"]).variable("WSL_UTF8", "1");
    let done = call.input(script).seconds(60).run().await?;
    if done.success { Ok(done.text()) } else { Err(format!("{distro}: {}", done.reason())) }
}

/// One word for a Linux shell.
fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// Rows of `wsl --list --verbose`: a star for the default one, name, state, version. The state
/// is translated by Windows, so it is not read here.
fn distros(verbose: &str, running: &str) -> Vec<Distro> {
    let running: Vec<&str> = running.lines().map(str::trim).collect();
    let row = |line: &str| {
        let line = line.trim();
        let usual = line.starts_with('*');
        let mut words = line.trim_start_matches('*').split_whitespace();
        let name = words.next()?;
        let version = words.last().filter(|v| v.bytes().all(|b| b.is_ascii_digit()))?;
        is_name(name).then(|| Distro { name: name.into(), version: version.into(), usual, running: running.contains(&name) })
    };
    verbose.lines().filter_map(row).collect()
}

/// `(name, friendly name)` from `wsl --list --online`: a table after some explanation.
fn online(text: &str) -> Vec<(String, String)> {
    let row = |line: &str| {
        let line = line.trim().trim_start_matches('*').trim();
        let (name, title) = line.split_once("  ")?;
        Some((name.to_owned(), title.trim().to_owned())).filter(|(name, title)| !title.is_empty() && is_name(name))
    };
    // The first line with columns is the header.
    text.lines().skip_while(|line| !line.trim().contains("  ")).skip(1).filter_map(row).collect()
}

async fn known() -> Result<Vec<Distro>, String> {
    let verbose = run(&["--list", "--verbose"], 30).await?;
    // This one fails when nothing is running.
    let running = run(&["--list", "--running", "--quiet"], 30).await.unwrap_or_default();
    Ok(distros(&verbose, &running))
}

fn failed(state: &mut Value, reason: &str) -> Value {
    let mut view = View::default();
    let again = view.action("Try Again", "reload", Value::Null);
    let row = kit::nothing("WSL did not answer", reason, &[again]);
    view.finish(state, "WSL", kit::list("", vec![row], &[]))
}

// ------------------------------------------------------------------ distributions

async fn load_distros(state: &mut Value) {
    let (known, shop) = tokio::join!(known(), run(&["--list", "--online"], 30));
    let offers = shop.as_deref().map(online).unwrap_or_default();
    // Without any distribution the first call fails too, but then there are some to install.
    state["error"] = match &known {
        Err(reason) if offers.is_empty() => json!(reason),
        _ => Value::Null,
    };
    state["offline"] = json!(shop.is_err());
    state["online"] = json!(offers);
    state["distros"] = json!(known.unwrap_or_default());
}

fn distro_view(state: &mut Value) -> Value {
    if let Some(reason) = state["error"].as_str().map(str::to_owned) {
        return failed(state, &reason);
    }
    let query = ui::text(state, "query").to_owned();
    let list: Vec<Distro> = serde_json::from_value(state["distros"].clone()).unwrap_or_default();
    let offers: Vec<(String, String)> = serde_json::from_value(state["online"].clone()).unwrap_or_default();
    let mut view = View::default();
    let again = view.action("Refresh", "reload", Value::Null);
    let mut rows = vec![];
    for distro in list.iter().filter(|d| kit::matches(&query, &d.name)) {
        let name = distro.name.as_str();
        let mut actions = vec![];
        if distro.running {
            actions.push(view.action("Open Terminal", "terminal", name));
            actions.push(view.action("Terminate Distro", "terminate", name));
        } else {
            actions.push(view.action("Start Distro", "start", name));
            actions.push(view.action("Open Terminal", "terminal", name));
        }
        actions.push(view.action("Uninstall Distro", "uninstall", name));
        actions.push(view.action("Copy Name", "copy", name));
        actions.push(again.clone());
        let icon = if distro.running { json!({"source": "CircleFilled", "tintColor": "green"}) } else { json!("Circle") };
        let version = format!("WSL {}", distro.version);
        let notes = [if distro.usual { "Default" } else { "" }, version.as_str()];
        rows.push(kit::row(name, name, if distro.running { "Running" } else { "Stopped" }, icon, &notes, actions));
    }
    let mut sections = vec![];
    if !rows.is_empty() {
        sections.push(ui::section("Installed", rows));
    }
    let offered = offers.iter().filter(|(name, title)| kit::matches(&query, &format!("{name} {title}"))).take(kit::PAGE);
    let offered: Vec<Value> = offered
        .map(|(name, title)| {
            let actions = vec![view.action("Install Distro", "install", name.as_str()), again.clone()];
            kit::row(&format!("online {name}"), title, name, json!("Download"), &[], actions)
        })
        .collect();
    if !offered.is_empty() {
        sections.push(ui::section("Available to install", offered));
    } else if state["offline"] == true && !sections.is_empty() && query.is_empty() {
        let row = kit::row("offline", "The list of distributions to install did not load", "", json!("ExclamationMark"), &[], vec![again.clone()]);
        sections.push(ui::section("Available to install", vec![row]));
    }
    if sections.is_empty() {
        sections.push(kit::nothing("Nothing matches", "Try another name.", &[again]));
    }
    view.finish(state, "WSL Distros", kit::list("Search distributions", sections, &[]))
}

async fn act_on_distro(ctx: &ExtensionContext, verb: &str, name: &str, state: &mut Value) -> CoreResult {
    if verb == "copy" {
        return ui::copy_text(ctx, name, "Name copied").await;
    }
    if !is_name(name) {
        return Err("That distribution name cannot be used".into());
    }
    let notice = match verb {
        "terminal" => {
            Launch::new(&wsl()?, ["-d", name, "--cd", "~"]).start().await?;
            return Ok(sdk::unchanged());
        }
        "install" => {
            // Its own window shows the progress and asks for the new user name.
            Launch::new(&wsl()?, ["--install", "-d", name]).start().await?;
            return Ok(ui::toast(&format!("Installing {name}. Follow the new window, then refresh this list."), "", true));
        }
        "start" => {
            // One sleeping process keeps the distribution running without a window.
            inside(name, "nohup sleep infinity >/dev/null 2>&1 &\n").await?;
            if !known().await?.iter().any(|d| d.name == name && d.running) {
                return Err(format!("{name} did not stay running"));
            }
            format!("{name} is running")
        }
        "terminate" => {
            if !kit::confirm(ctx, &format!("Terminate {name}?"), "Everything running in it stops at once. Unsaved work is lost.", "Terminate").await? {
                return Ok(sdk::unchanged());
            }
            run(&["--terminate", name], 60).await?;
            format!("{name} is stopped")
        }
        "uninstall" => {
            let detail = "All files, programs and settings inside it are deleted for good. There is no undo.";
            if !kit::confirm(ctx, &format!("Uninstall {name} and delete all its files?"), detail, "Uninstall").await? {
                return Ok(sdk::unchanged());
            }
            run(&["--unregister", name], 240).await?;
            format!("{name} is uninstalled")
        }
        _ => return Ok(sdk::unchanged()),
    };
    load_distros(state).await;
    Ok(kit::with_notice(distro_view(state), &notice, true))
}

// ------------------------------------------------------------------ projects

/// `(id, name, runs in a terminal)`.
const EDITORS: [(&str, &str, bool); 7] = [
    ("vscode", "VS Code", false),
    ("cursor", "Cursor", false),
    ("antigravity", "Antigravity", false),
    ("notepadplusplus", "Notepad++", false),
    ("vim", "Vim", true),
    ("nano", "Nano", true),
    ("micro", "Micro", true),
];

/// The window program of an editor. Its command on the PATH is a script next to it, which would
/// read special characters in a project's name.
fn window_program(id: &str) -> Option<PathBuf> {
    let (command, file, usual) = match id {
        "vscode" => ("code", "Code.exe", "Microsoft VS Code/Code.exe"),
        "cursor" => ("cursor", "Cursor.exe", "cursor/Cursor.exe"),
        "antigravity" => ("antigravity", "Antigravity.exe", "Antigravity/Antigravity.exe"),
        "notepadplusplus" => ("notepad++", "notepad++.exe", "Notepad++/notepad++.exe"),
        _ => return None,
    };
    let beside = |found: PathBuf| {
        if found.extension().is_some_and(|end| end.eq_ignore_ascii_case("exe")) {
            return Some(found);
        }
        found.ancestors().skip(1).take(6).map(|folder| folder.join(file)).find(|path| path.is_file())
    };
    places::program(command).and_then(beside).or_else(|| places::installed(usual))
}

/// Lists folders and editors of one distribution. Folders come as absolute paths.
fn script(roots: &[&str]) -> String {
    let roots: Vec<String> = roots.iter().map(|root| quoted(root)).collect();
    format!(
        "for root in {}; do\n\
         case \"$root\" in '~') root=\"$HOME\" ;; '~/'*) root=\"$HOME/${{root#??}}\" ;; esac\n\
         find \"$root\" -mindepth 1 -maxdepth 1 -type d ! -name '.*' 2>/dev/null | head -n 1000\n\
         done\n\
         echo '--editors'\n\
         for editor in vim nano micro; do command -v \"$editor\" >/dev/null 2>&1 && echo \"$editor\"; done\n\
         exit 0\n",
        roots.join(" ")
    )
}

/// `(folders, editors)` from the answer to `script`.
fn answer(text: &str) -> (Vec<String>, Vec<String>) {
    let (folders, editors) = text.split_once("--editors").unwrap_or((text, ""));
    let lines = |text: &str| text.lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.trim().is_empty()).map(str::to_owned).collect::<Vec<_>>();
    (lines(folders).into_iter().filter(|p| p.starts_with('/')).collect(), lines(editors))
}

async fn load_projects(preferences: &Value, state: &mut Value) {
    state["error"] = Value::Null;
    let typed = ui::text(preferences, "projectRoots");
    let mut roots: Vec<&str> = typed.split(',').map(str::trim).filter(|r| !r.is_empty()).collect();
    if roots.is_empty() {
        roots.push("~");
    }
    let running: Vec<Distro> = match known().await {
        Ok(list) => list.into_iter().filter(|d| d.running).collect(),
        Err(reason) => {
            state["error"] = json!(reason);
            return;
        }
    };
    let mut work = tokio::task::JoinSet::new();
    for distro in &running {
        let (name, script) = (distro.name.clone(), script(&roots));
        work.spawn(async move { (inside(&name, &script).await, name) });
    }
    let (mut projects, mut editors, mut problems) = (vec![], vec![], vec![]);
    while let Some(done) = work.join_next().await {
        match done {
            Ok((Ok(text), distro)) => {
                let (folders, found) = answer(&text);
                projects.extend(folders.into_iter().map(|path| Project { distro: distro.clone(), path }));
                editors.extend(found);
            }
            Ok((Err(reason), _)) => problems.push(reason),
            Err(_) => {}
        }
    }
    projects.sort_by_cached_key(|p| (p.path.rsplit('/').next().unwrap_or_default().to_lowercase(), p.distro.clone(), p.path.clone()));
    projects.dedup();
    projects.truncate(5000);
    editors.extend(EDITORS.iter().filter(|(id, ..)| window_program(id).is_some()).map(|(id, ..)| (*id).to_owned()));
    if projects.is_empty() && !problems.is_empty() {
        state["error"] = json!(problems.join("\n"));
    }
    state["running"] = json!(running.len());
    state["projects"] = json!(projects);
    state["editors"] = json!(editors);
}

fn available(state: &Value) -> Vec<(&'static str, &'static str, bool)> {
    EDITORS.into_iter().filter(|(id, ..)| state["editors"].as_array().is_some_and(|list| list.iter().any(|e| e == id))).collect()
}

async fn project_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    if let Some(reason) = state["error"].as_str().map(str::to_owned) {
        return Ok(failed(state, &reason));
    }
    let store = sdk::read_store(ctx, STORE).await?;
    let editors = available(state);
    let chosen = editors.iter().find(|(id, ..)| store["id"] == *id).or(editors.first()).copied();
    let query = ui::text(state, "query").to_owned();
    let all: Vec<Project> = serde_json::from_value(state["projects"].clone()).unwrap_or_default();
    let found: Vec<&Project> = all.iter().filter(|p| kit::matches(&query, &format!("{} {}", p.distro, p.path))).collect();
    let mut view = View::default();
    let again = view.action("Refresh", "reload", Value::Null);
    let settings = view.action("Open Settings", "settings", Value::Null);
    let mut rows = vec![];
    for project in found.iter().take(kit::PAGE) {
        let data = json!(project);
        let mut actions = vec![];
        if let Some((id, name, _)) = chosen {
            actions.push(view.action(&format!("Open in {name}"), "edit", json!({"editor": id, "project": data})));
        }
        actions.push(view.action("Open in Explorer", "explorer", data.clone()));
        actions.push(view.action("Open Terminal Here", "shell", data));
        actions.push(view.action("Copy Path", "copy", project.path.as_str()));
        actions.extend([again.clone(), settings.clone()]);
        let title = project.path.rsplit('/').next().unwrap_or(&project.path);
        let id = format!("{}:{}", project.distro, project.path);
        rows.push(kit::row(&id, title, &project.path, json!("Folder"), &[&project.distro], actions));
    }
    let rows = if state["running"] == 0 {
        vec![kit::nothing("No distribution is running", "Start one in Manage WSL Distros, then refresh.", &[again])]
    } else if all.is_empty() {
        vec![kit::nothing("No projects found", "Set the folders to look in under Project Directories.", &[settings, again])]
    } else if rows.is_empty() {
        vec![kit::nothing("Nothing matches", "Try another name.", &[again])]
    } else {
        let mut title = kit::plural(found.len(), "project", "projects");
        if found.len() > kit::PAGE {
            title.push_str(&format!(" · first {} shown", kit::PAGE));
        }
        if chosen.is_none() {
            title.push_str(" · no supported editor found");
        }
        vec![ui::section(&title, rows)]
    };
    let mut root = kit::list("Search projects", rows, &[]);
    if let Some((id, ..)) = chosen {
        root["props"]["searchBarAccessory"] = view.dropdown("Editor", id, "editor", editors.iter().map(|(id, name, _)| (*id, *name)));
    }
    Ok(view.finish(state, "WSL Projects", root))
}

async fn windows_path(project: &Project) -> Result<String, String> {
    let text = inside(&project.distro, &format!("wslpath -w {}\n", quoted(&project.path))).await?;
    let path = text.trim().to_owned();
    if path.starts_with(r"\\") || path.get(1..3) == Some(r":\") { Ok(path) } else { Err("The folder has no Windows path".into()) }
}

/// The address of a folder in a distribution, as VS Code and Cursor know it.
fn remote_address(project: &Project) -> String {
    let path: Vec<String> = project.path.split('/').map(sdk::encode_component).collect();
    format!("vscode-remote://wsl%2B{}{}", sdk::encode_component(&project.distro), path.join("/"))
}

async fn edit(id: &str, project: &Project) -> Result<(), String> {
    let (distro, path) = (project.distro.as_str(), project.path.as_str());
    let launch = match id {
        "vim" => Launch::new(&wsl()?, ["-d", distro, "--cd", path, "-e", "vim", "."]),
        // These two edit files only, so they start empty in the project's folder.
        "nano" | "micro" => Launch::new(&wsl()?, ["-d", distro, "--cd", path, "-e", id]),
        _ => {
            let program: &Path = &window_program(id).ok_or("That editor is no longer installed")?;
            match id {
                "vscode" | "cursor" => Launch::new(program, ["--folder-uri".to_owned(), remote_address(project)]),
                "notepadplusplus" => Launch::new(program, ["-openFoldersAsWorkspace".to_owned(), windows_path(project).await?]),
                _ => Launch::new(program, [windows_path(project).await?]),
            }
        }
    };
    launch.start().await
}

async fn act_on_project(ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, state: &mut Value) -> CoreResult {
    let project = |value: &Value| {
        let project: Project = serde_json::from_value(value.clone()).unwrap_or_default();
        Some(project).filter(|p| is_name(&p.distro) && p.path.starts_with('/')).ok_or("That project cannot be opened")
    };
    match verb {
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Path copied").await,
        "editor" => {
            let id = ui::text(&payload["formValues"], "value").to_owned();
            sdk::update_store(ctx, STORE, move |store| {
                store["id"] = json!(id);
                Ok(())
            })
            .await?;
            return project_view(ctx, state).await;
        }
        "edit" => edit(ui::text(&data, "editor"), &project(&data["project"])?).await?,
        "explorer" => {
            let path = windows_path(&project(&data)?).await?;
            ui::checked(sdk::open(ctx, &path).await?, "The folder could not be opened")?;
        }
        "shell" => {
            let project = project(&data)?;
            Launch::new(&wsl()?, ["-d", project.distro.as_str(), "--cd", project.path.as_str()]).start().await?;
        }
        _ => {}
    }
    Ok(sdk::unchanged())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (projects, mut action) = (command == "open-project", None);
    match op {
        "extension:run-command" => *state = json!({}),
        "extension:search-text-changed" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500));
            return if projects { project_view(ctx, state).await } else { Ok(distro_view(state)) };
        }
        "extension:invoke-action" => action = ui::route(state, payload),
        _ => return Ok(sdk::unchanged()),
    }
    match action {
        Some((verb, _)) if verb == "settings" => return kit::open_settings(ctx).await,
        Some((verb, data)) if verb != "reload" => {
            return if projects {
                act_on_project(ctx, &verb, data, payload, state).await
            } else {
                act_on_distro(ctx, &verb, data.as_str().unwrap_or_default(), state).await
            };
        }
        _ => {}
    }
    if projects {
        load_projects(&payload["preferences"], state).await;
        project_view(ctx, state).await
    } else {
        load_distros(state).await;
        Ok(distro_view(state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distributions_are_read_in_any_language() {
        let verbose = "  ИМЯ       СОСТОЯНИЕ       ВЕРСИЯ\r\n* Ubuntu-22.04    Выполняется    2\r\n  Alpine    Остановлено сейчас    1\r\n\r\n";
        let found = distros(verbose, "Ubuntu-22.04\r\n");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], Distro { name: "Ubuntu-22.04".into(), version: "2".into(), usual: true, running: true });
        assert_eq!((found[1].name.as_str(), found[1].usual, found[1].running), ("Alpine", false, false));
        assert!(distros("", "").is_empty() && distros("Windows Subsystem for Linux has no installed distributions.", "").is_empty());
    }

    #[test]
    fn distributions_to_install_follow_the_header() {
        let text = "The following is a list of valid distributions.\nInstall using 'wsl.exe --install <Distro>'.\n\nNAME            FRIENDLY NAME\n* Ubuntu        Ubuntu\nDebian          Debian GNU/Linux\n";
        assert_eq!(online(text), [("Ubuntu".into(), "Ubuntu".into()), ("Debian".into(), "Debian GNU/Linux".into())]);
        assert!(online("").is_empty() && online("no network").is_empty());
    }

    #[test]
    fn folders_cannot_leave_their_quotes() {
        let text = script(&["~", "~/it's; rm -rf ~", "/srv"]);
        assert!(text.starts_with(r"for root in '~' '~/it'\''s; rm -rf ~' '/srv'; do"), "{text}");
        assert!(text.contains("$HOME/${root#??}"), "{text}");
    }

    #[test]
    fn answers_are_split_into_folders_and_editors() {
        let (folders, editors) = answer("/home/me/Проект один\nnoise\n/srv/a.b\n--editors\nvim\nmicro\n");
        assert_eq!((folders, editors), (vec!["/home/me/Проект один".to_owned(), "/srv/a.b".into()], vec!["vim".to_owned(), "micro".into()]));
        assert_eq!(answer(""), (vec![], vec![]));
    }

    #[test]
    fn remote_addresses_are_encoded() {
        let project = Project { distro: "Ubuntu-22.04".into(), path: "/home/me/a b#1".into() };
        assert_eq!(remote_address(&project), "vscode-remote://wsl%2BUbuntu-22.04/home/me/a%20b%231");
    }

    #[test]
    fn odd_names_are_refused() {
        assert!(is_name("Ubuntu-22.04") && is_name("Мой"));
        for wrong in ["", "-d", "a b", "a\"b", "a&b"] {
            assert!(!is_name(wrong), "{wrong}");
        }
    }
}
