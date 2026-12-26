//! Monorepo Manager: the projects of one folder, the packages inside them, and what to open them with.
use crate::{
    kit::{self, Panel, Step, View},
    terminal,
};
use project::{Package, Project, Team};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod project;

const STORE: &str = "workspaces";
const DAY: i64 = 86_400_000;
const FEEDBACK: &str = "https://github.com/tung-dang/raycast-monorepo-manager/issues";
const SHOW: &str = if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" };
const EDITORS: [(&str, &str); 2] = [("Visual Studio Code", "enter"), ("Sublime Text", "s")];
/// The most text of a README that is shown.
const README: usize = 200_000;

fn root(payload: &Value) -> Result<PathBuf, &'static str> {
    let setting = &payload["preferences"]["rootSourceFolder"];
    let text = setting.as_str().or_else(|| setting[0].as_str()).unwrap_or_default().trim();
    if text.is_empty() {
        return Err("Choose the Folder of Your Projects");
    }
    let path = match text.strip_prefix("~/").and_then(|rest| Some(dirs::home_dir()?.join(rest))) {
        Some(path) => path,
        None => PathBuf::from(text),
    };
    if path.is_absolute() && path.is_dir() { Ok(path) } else { Err("The Folder of Your Projects Was Not Found") }
}

// ---- The remembered list ----

async fn refresh(ctx: &ExtensionContext, root: PathBuf) -> Result<Vec<Project>, String> {
    let folder = root.clone();
    let found = kit::blocking(move || project::projects(&folder)).await?;
    let rows: Vec<Value> = found.iter().map(|project| json!([project.name, project.path, project.package])).collect();
    let saved = json!({"root": root.to_string_lossy(), "at": kit::now(), "rows": rows});
    let save = move |store: &mut Value| {
        *store = saved;
        Ok(())
    };
    // Without the store the list is read again the next time.
    let _ = sdk::update_store(ctx, STORE, save).await;
    Ok(found)
}

/// The projects from the store while they are fresh enough, otherwise from the disk.
async fn projects(ctx: &ExtensionContext, payload: &Value, root: PathBuf) -> Result<Vec<Project>, String> {
    let limit = kit::preference(payload, "cacheDuration").parse::<i64>().ok().filter(|limit| *limit > 0).unwrap_or(DAY);
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let age = kit::now().saturating_sub(saved["at"].as_i64().unwrap_or(0));
    if saved["root"] == *root.to_string_lossy() && (0..=limit).contains(&age) {
        let project = |row: &Value| Some(Project { name: row[0].as_str()?.into(), path: row[1].as_str()?.into(), package: row[2] == true });
        return Ok(kit::list(&saved["rows"]).iter().filter_map(project).collect());
    }
    refresh(ctx, root).await
}

// ---- Actions ----

/// The actions that every folder has. `remote` is the page of its repository.
fn common(view: &mut View, path: &str, remote: Option<&str>, links: &[(&str, &str)]) -> Vec<String> {
    let mut actions = vec![];
    for (editor, key) in EDITORS {
        let id = view.act(&format!("Open in {editor}"), "editor", json!([path, editor]));
        actions.push(view.keyed(id, &["cmd"], key));
    }
    actions.extend(links.iter().map(|(title, link)| view.act(title, "open", *link)));
    let show = view.act(SHOW, "reveal", path);
    let copy = view.act("Copy Path", "copy", path);
    let terminal = view.act("Open in Terminal", "terminal", path);
    let with = view.act("Open With…", "push", json!({"screen": "apps", "q": "", "path": path}));
    actions.extend([view.keyed(show, &["cmd"], "o"), view.keyed(copy, &["cmd"], "c"), view.keyed(terminal, &["cmd"], "t"), view.keyed(with, &["cmd", "shift"], "o")]);
    if let Some(remote) = remote {
        let id = view.act("Open Remote URL", "open", remote);
        actions.push(view.keyed(id, &["cmd"], "r"));
    }
    actions.extend([view.act("Submit Feedback", "open", FEEDBACK), view.danger("Move to Trash", "trash", path), view.act("Clear Cache", "clear-cache", Value::Null)]);
    actions
}

/// The row for a list that is longer than one screen.
fn title(all: usize, shown: usize, one: &str) -> String {
    if shown < all { format!("{shown} of {all}. Type a name to find the others.") } else { kit::count(all, one) }
}

async fn home(ctx: &ExtensionContext, payload: &Value, state: &mut Value, root: PathBuf) -> CoreResult {
    let (mut view, query) = (View::default(), kit::query(state));
    let all = projects(ctx, payload, root).await?;
    let found: Vec<Project> = all.into_iter().filter(|project| kit::matches(&query, &[&project.name])).collect();
    let count = found.len();
    let shown = kit::blocking(move || {
        let page = found.into_iter().take(kit::MAX_ROWS);
        Ok(page.map(|project| (project::remote(Path::new(&project.path)), project)).collect::<Vec<_>>())
    })
    .await?;
    let mut rows = vec![];
    for (remote, project) in &shown {
        let mut actions = vec![];
        if project.package {
            actions.push(view.act("Show List of Packages", "push", json!({"screen": "packages", "q": "", "name": project.name, "path": project.path})));
        } else {
            actions.push(view.act(SHOW, "reveal", project.path.as_str()));
        }
        actions.extend(common(&mut view, &project.path, remote.as_deref(), &[]).into_iter().filter(|id| project.package || *id != actions[0]).collect::<Vec<_>>());
        let icon = if project.package { "📦" } else { "📁" };
        rows.push(kit::row(&project.path, &kit::line(&project.name), &kit::line(&project.path), icon, &[], &actions));
    }
    if rows.is_empty() {
        let actions = [view.act("Clear Cache", "clear-cache", Value::Null), view.act("Open Settings", "settings", Value::Null)];
        return Ok(kit::notice(state, view, "No Projects Found", "No folder in the folder of your projects has this name.", &actions));
    }
    let section = ui::section(&title(count, rows.len(), "folder"), rows);
    Ok(kit::finish(state, view, "Manage Monorepo", ui::node("List", json!({"searchBarPlaceholder": "Search projects"}), vec![section])))
}

/// The links of a team: its Slack channel and its project.
fn links(payload: &Value, team: Option<&Team>) -> (Option<String>, Option<String>) {
    let Some(team) = team else { return (None, None) };
    let template = kit::preference(payload, "slackRedirectLink");
    let slack = (!team.slack.is_empty() && !template.is_empty()).then(|| template.replace("{query}", &sdk::encode_component(&team.slack.replace('#', ""))));
    let safe = |link: String| tezbar_port_kit::web::safe_link(&link);
    (slack.and_then(safe), safe(team.project.clone()))
}

async fn packages(payload: &Value, state: &mut Value) -> CoreResult {
    let (mut view, screen, query) = (View::default(), kit::top(state), kit::query(state));
    let (root, field) = (PathBuf::from(ui::text(&screen, "path")), kit::preference(payload, "mainFieldName"));
    let folder = root.clone();
    let read = kit::blocking(move || {
        let packages = project::packages(&folder, &field)?;
        Ok((packages, project::remote(&folder)))
    });
    let (all, remote) = read.await?;
    let name = kit::line(ui::text(&screen, "name"));
    let count = all.len();
    let found: Vec<Package> = all.into_iter().filter(|package| kit::matches(&query, &[&package.name, &package.description, &package.team])).collect();
    let (matching, shown) = (found.len(), found.into_iter().take(kit::MAX_ROWS).collect::<Vec<_>>());
    let (folder, teams) = (root.clone(), shown.iter().map(|package| package.team.clone()).collect::<Vec<_>>());
    let teams = kit::blocking(move || Ok(teams.iter().map(|name| project::team(&folder, name)).collect::<Vec<_>>())).await?;
    let mut rows = vec![];
    for (package, team) in shown.iter().zip(&teams) {
        let path = package.path.to_string_lossy();
        let (slack, project) = links(payload, team.as_ref());
        let extra: Vec<(&str, &str)> = [("Open Slack Channel", &slack), ("Open Jira Project Link", &project)].into_iter().filter_map(|(title, link)| Some((title, link.as_deref()?))).collect();
        let mut actions = vec![view.act("See Package Details", "push", json!({"screen": "package", "root": screen["path"], "path": path}))];
        actions.extend(common(&mut view, &path, remote.as_deref(), &extra));
        let team = if package.team.is_empty() { String::new() } else { format!("👥 {}", package.team) };
        rows.push(kit::row(&path, &kit::line(&package.name), &kit::line(&package.description), "📦", &[&team], &actions));
    }
    if rows.is_empty() {
        return Ok(kit::notice(state, view, "No Packages Found", "No package of this project fits.", &[]));
    }
    let hint = format!("There are {} in {name}", kit::count(count, "package"));
    let section = ui::section(&title(matching, rows.len(), "package"), rows);
    Ok(kit::finish(state, view, &format!("Packages in {name}"), ui::node("List", json!({"searchBarPlaceholder": hint}), vec![section])))
}

fn overview(package: &Package, team: Option<&Team>, slack: Option<&str>, project: Option<&str>, readme: &str) -> String {
    let none = || "none".to_owned();
    let or_none = |text: &str| if text.is_empty() { none() } else { ui::escape_markdown(text) };
    let link = |text: &str, address: Option<&str>| match address {
        // A bracket would end the link too early.
        Some(address) => format!("[{}]({})", ui::escape_markdown(text), address.replace('(', "%28").replace(')', "%29")),
        None => or_none(text),
    };
    let team_text = |of: fn(&Team) -> &str| team.map(of).unwrap_or_default();
    let (channel, page) = (team_text(|team| &team.slack), team_text(|team| &team.project));
    let mut text = format!(
        "## Package overview\n\n- **Package name**: {}\n- **Version**: {}\n- **Slack**: {}\n- **Project**: {}\n- **Team name**: {}\n- **Responsible individual**: {}\n",
        ui::escape_markdown(&package.name),
        or_none(&package.version),
        link(channel, slack),
        link(page, project),
        or_none(&package.team),
        or_none(team_text(|team| &team.responsible)),
    );
    let members = team.map(|team| team.members.as_slice()).unwrap_or_default();
    text.push_str(&format!("- **Members**: {}\n", if members.is_empty() { "none" } else { "" }));
    members.iter().for_each(|member| text.push_str(&format!("  - {}\n", ui::escape_markdown(member))));
    if !readme.trim().is_empty() {
        text.push_str(&format!("\n---\n\n{}", kit::foreign_markdown(&kit::clip(readme, README))));
    }
    text
}

async fn package(payload: &Value, state: &mut Value) -> CoreResult {
    let (mut view, screen, field) = (View::default(), kit::top(state), kit::preference(payload, "mainFieldName"));
    let (root, path) = (PathBuf::from(ui::text(&screen, "root")), PathBuf::from(ui::text(&screen, "path")));
    let place = path.clone();
    let read = kit::blocking(move || {
        let package = project::package_at(&place, &field).ok_or("The package.json of this package cannot be read any more")?;
        let team = project::team(&root, &package.team);
        Ok((package, team, project::read(&place.join("README.md")).unwrap_or_default(), project::remote(&root)))
    });
    let (package, team, readme, remote) = read.await?;
    let (slack, jira) = links(payload, team.as_ref());
    let extra: Vec<(&str, &str)> = [("Open Slack Channel", &slack), ("Open Jira Project Link", &jira)].into_iter().filter_map(|(title, link)| Some((title, link.as_deref()?))).collect();
    let actions = common(&mut view, &path.to_string_lossy(), remote.as_deref(), &extra);
    let text = overview(&package, team.as_ref(), slack.as_deref(), jira.as_deref(), &readme);
    Ok(kit::finish(state, view, &format!("Details of {}", kit::line(&package.name)), kit::detail(&text, vec![], &actions)))
}

// ---- Programs ----

async fn applications(ctx: &ExtensionContext) -> Result<Vec<(String, String)>, String> {
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let pair = |app: &Value| (ui::text(app, "name").trim().to_owned(), ui::text(app, "path").to_owned());
    let mut apps: Vec<_> = kit::list(&apps).iter().map(pair).filter(|(name, path)| !name.is_empty() && !path.is_empty()).collect();
    apps.sort_by_cached_key(|(name, path)| (name.to_lowercase(), path.starts_with("shell:")));
    Ok(apps)
}

async fn open_with(ctx: &ExtensionContext, path: &str, app: &str) -> CoreResult {
    // A backslash at the end would swallow the quote behind it.
    let path = if cfg!(windows) && path.ends_with('\\') { format!("{path}.") } else { path.to_owned() };
    ui::checked(ctx.host("host.shell.openWithApp", json!({"path": path, "appPath": app})).await?, "The application could not be opened")?;
    Ok(sdk::unchanged())
}

async fn open_editor(ctx: &ExtensionContext, path: &str, editor: &str) -> CoreResult {
    let wanted = editor.to_lowercase();
    let apps = applications(ctx).await?;
    // The installer for one user adds a word to the name.
    let app = apps.iter().find(|(name, _)| name.to_lowercase() == wanted || name.to_lowercase() == format!("{wanted} (user)"));
    let (_, app) = app.ok_or_else(|| format!("{editor} was not found on this computer. “Open With…” shows the other applications."))?;
    open_with(ctx, path, app).await
}

async fn apps(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let (mut view, screen, query) = (View::default(), kit::top(state), kit::query(state));
    let all = applications(ctx).await?;
    let found = all.iter().filter(|(name, _)| kit::matches(&query, &[name])).take(kit::MAX_ROWS);
    let rows: Vec<Value> = found
        .map(|(name, app)| {
            let open = view.act("Open", "with", json!([screen["path"], app]));
            kit::row(app, &kit::line(name), "", "🚀", &[], &[open])
        })
        .collect();
    if rows.is_empty() {
        return Ok(kit::notice(state, view, "No Applications Found", "Try another name.", &[]));
    }
    Ok(kit::finish(state, view, "Open With", ui::node("List", json!({"searchBarPlaceholder": "Search applications"}), rows)))
}

// ---- The trash ----

/// Tests have a trash of their own.
#[cfg(feature = "fixture-network")]
fn discard(path: &Path, data: &Path) -> Result<(), String> {
    let trash = data.join("fixture-trash");
    std::fs::create_dir_all(&trash).map_err(|error| error.to_string())?;
    std::fs::rename(path, trash.join(path.file_name().unwrap_or_default())).map_err(|error| error.to_string())
}

#[cfg(not(feature = "fixture-network"))]
fn discard(path: &Path, _data: &Path) -> Result<(), String> {
    #[allow(unused_mut)]
    let mut trash = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        // The other way asks for permission to control the Finder.
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        trash.set_delete_method(DeleteMethod::NsFileManager);
    }
    trash.delete(path).map_err(|_| "The folder could not be moved to the trash. Another program may be using it.".into())
}

async fn throw_away(ctx: &ExtensionContext, root: &Path, path: &str) -> Result<bool, String> {
    let folder = PathBuf::from(path);
    // Only what is inside the folder of the settings.
    if !folder.starts_with(root) || folder == root || !folder.is_dir() {
        return Err("This folder is no longer there".into());
    }
    if !kit::confirm(ctx, "Move this folder to the trash?", path, "Move to Trash").await? {
        return Ok(false);
    }
    let data = ctx.paths.data_dir.clone();
    kit::blocking(move || discard(&folder, &data)).await?;
    Ok(true)
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let root = match root(payload) {
        Ok(root) => root,
        Err(reason) => return Ok(kit::needs_settings(state, reason, "Set “Root Source Folder Path” in the extension settings to the folder that holds all your projects.")),
    };
    match ui::text(&kit::top(state), "screen") {
        "packages" => packages(payload, state).await,
        "package" => package(payload, state).await,
        "apps" => apps(ctx, state).await,
        _ => home(ctx, payload, state, root).await,
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        // As in the original, the list is read again at the end and is ready for the next time.
        if let Ok(root) = root(payload) {
            let _ = refresh(ctx, root).await;
        }
        return Ok(sdk::unchanged());
    }
    let (verb, data) = match kit::step(ctx, op, payload, state, json!({"screen": "home", "q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(ctx, payload, state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    let text = data.as_str().unwrap_or_default();
    let pair = (data[0].as_str().unwrap_or_default(), data[1].as_str().unwrap_or_default());
    match verb.as_str() {
        "editor" => return open_editor(ctx, pair.0, pair.1).await,
        "with" => return open_with(ctx, pair.0, pair.1).await,
        "terminal" => {
            terminal::open(ctx, text).await?;
            return Ok(sdk::unchanged());
        }
        "reveal" => {
            ui::checked(ctx.host("host.shell.reveal", json!({"path": text})).await?, "The folder could not be shown")?;
            return Ok(sdk::unchanged());
        }
        "trash" => {
            let root = root(payload)?;
            if !throw_away(ctx, &root, text).await? {
                return Ok(sdk::unchanged());
            }
            refresh(ctx, root).await?;
            let screen = kit::top(state);
            // Without its folder this page has nothing to show.
            if Path::new(ui::text(&screen, "path")).starts_with(text) {
                kit::pop(state);
            }
            return Ok(kit::say(show(ctx, payload, state).await?, "Moved to the trash"));
        }
        "clear-cache" => {
            let clear = |saved: &mut Value| {
                *saved = json!({});
                Ok(())
            };
            sdk::update_store(ctx, STORE, clear).await.map_err(|_| "The cache could not be cleared")?;
            return Ok(kit::say(show(ctx, payload, state).await?, "Cache cleared"));
        }
        _ => {}
    }
    show(ctx, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overview_names_the_team() {
        let package = Package { name: "@a/b_c".into(), description: String::new(), version: String::new(), team: "Команда".into(), path: PathBuf::new() };
        let team = Team { slack: "#dev".into(), project: "https://jira.example/x".into(), responsible: String::new(), members: vec!["Lead*".into()] };
        let payload = json!({"preferences": {"slackRedirectLink": "https://x.slack.com/app_redirect?channel={query}"}});
        let (slack, project) = links(&payload, Some(&team));
        assert_eq!(slack.as_deref(), Some("https://x.slack.com/app_redirect?channel=dev"));
        let text = overview(&package, Some(&team), slack.as_deref(), project.as_deref(), "# Read ![x](https://a.b/c)");
        assert!(text.contains("(https://x.slack.com/app_redirect?channel=dev)") && text.contains("Команда") && text.contains("Lead\\*"), "{text}");
        assert!(text.contains("**Version**: none") && !text.contains("![x]"), "{text}");
        assert_eq!(links(&json!({}), Some(&Team { project: "ABC".into(), ..team })), (None, None));
        assert!(overview(&package, None, None, None, "").contains("**Members**: none"));
    }

    #[test]
    fn the_folder_must_exist() {
        let folder = tempfile::tempdir().unwrap();
        let of = |value: Value| root(&json!({"preferences": {"rootSourceFolder": value}}));
        assert_eq!(of(json!(folder.path())), Ok(folder.path().to_owned()));
        assert_eq!(of(json!([folder.path()])), Ok(folder.path().to_owned()));
        assert!(of(json!("")).unwrap_err().contains("Choose") && of(json!("relative")).unwrap_err().contains("Not Found") && root(&Value::Null).is_err());
    }
}
