//! Repository Manager: the Git checkouts below one folder, how they stand, and what to do next.
mod config;
mod health;
mod pages;
mod scan;
mod scripts;

use crate::launch::{self, App};
use crate::{git, kit, places};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const LIBRARY: &str = "library";
const CACHE: &str = "cache";
const HEALTH_FILTERS: &[(&str, &str)] = &[
    ("needs-attention", "Needs Attention"),
    ("dirty", "Uncommitted Changes"),
    ("ahead", "Ahead"),
    ("behind", "Behind"),
    ("no-upstream", "No Upstream"),
];

#[derive(Clone, Debug, Default)]
pub struct Project {
    name: String,
    description: String,
    path: String,
    /// The name of the folder around it, by which the list is grouped.
    folder: String,
    remotes: Vec<git::Remote>,
    /// Web addresses by name.
    addresses: Vec<(String, String)>,
    config: Value,
    trouble: bool,
}

impl Project {
    fn read(path: &str, template: &str) -> Self {
        let stored = config::read(path).map(|config| config.data);
        let trouble = matches!(stored, Some(Err(_)));
        let config = stored.and_then(Result::ok).map_or(Value::Null, Value::Object);
        let own = |key: &str| ui::clean_line(ui::text(&config, key), 300);
        let name = Some(own("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| places::name(Path::new(path)));
        Self {
            description: own("description"),
            folder: places::name(Path::new(&places::parent(path))),
            remotes: git::remotes(Path::new(path)),
            addresses: config::addresses(&name, &config, template),
            path: path.to_owned(),
            name,
            config,
            trouble,
        }
    }
}

#[derive(Debug, Default)]
struct Loaded {
    projects: Vec<Project>,
    cut: bool,
    missing: bool,
}

/// Where the list of repositories comes from.
#[derive(Clone, Copy, PartialEq)]
enum Load {
    /// As last shown.
    Kept,
    /// The stored list of folders when that is allowed; their settings are read again.
    Stored,
    /// A new scan.
    Fresh,
}

static LOADED: Mutex<Option<(String, Arc<Loaded>)>> = Mutex::new(None);

fn depth(preferences: &Value) -> usize {
    ui::text(preferences, "maxScanningLevels").trim().parse().ok().filter(|n| *n > 0).unwrap_or(3).min(10)
}

fn template(preferences: &Value) -> String {
    ui::text(preferences, "localProjectUrlTemplate").to_owned()
}

async fn load(ctx: &ExtensionContext, preferences: &Value, how: Load) -> Result<Arc<Loaded>, String> {
    let root = places::expand(ui::text(preferences, "projectsPath"));
    let (depth, template) = (depth(preferences), template(preferences));
    let folders_key = format!("{depth}|{}", places::key(&root.to_string_lossy()));
    let key = format!("{folders_key}|{template}");
    if how == Load::Kept {
        let last = LOADED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, loaded)) = last.as_ref().filter(|(known, _)| *known == key) {
            return Ok(loaded.clone());
        }
    }
    let store = preferences["enableProjectsCaching"] == true;
    let stored: Option<Vec<String>> = if store && how != Load::Fresh {
        let saved = sdk::read_store(ctx, CACHE).await.unwrap_or_default();
        let paths = saved["paths"].as_array().filter(|_| saved["key"] == folders_key);
        paths.map(|list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect())
    } else {
        None
    };
    let scanned = stored.is_none();
    let work = move || {
        if !root.is_absolute() || !root.is_dir() {
            return Loaded { missing: true, ..Loaded::default() };
        }
        let found = match stored {
            Some(paths) => scan::Found { paths: paths.into_iter().filter(|p| git::common_dir(Path::new(p)).is_some()).collect(), cut: false },
            None => scan::scan(&root, depth),
        };
        Loaded { projects: found.paths.iter().map(|path| Project::read(path, &template)).collect(), cut: found.cut, missing: false }
    };
    let loaded = Arc::new(tokio::task::spawn_blocking(work).await.map_err(|e| e.to_string())?);
    if store && scanned && !loaded.missing {
        let paths: Vec<String> = loaded.projects.iter().map(|p| p.path.clone()).collect();
        // Without the stored list the next start only takes longer.
        let _ = sdk::update_store(ctx, CACHE, move |saved| {
            saved["key"] = json!(folders_key);
            saved["paths"] = json!(paths);
            Ok(())
        })
        .await;
    }
    *LOADED.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, loaded.clone()));
    Ok(loaded)
}

/// One repository, read anew: its screens show the present state.
async fn project(preferences: &Value, path: &str) -> Result<Project, String> {
    let (path, template) = (path.to_owned(), template(preferences));
    tokio::task::spawn_blocking(move || {
        if !Path::new(&path).is_dir() {
            return Err(format!("{} no longer exists. Refresh the list.", places::display(&path)));
        }
        Ok(Project::read(&path, &template))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Favorites, tags and recent use, kept by path.
#[derive(Default)]
struct Library(Value);

impl Library {
    async fn read(ctx: &ExtensionContext) -> Result<Self, String> {
        sdk::read_store(ctx, LIBRARY).await.map(Self)
    }

    fn favorite(&self, path: &str) -> bool {
        self.0["favorites"].get(places::key(path)).is_some()
    }

    fn tags(&self, path: &str) -> Vec<String> {
        let list = self.0["tags"].get(places::key(path)).and_then(Value::as_array);
        list.into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
    }

    fn opened(&self, path: &str) -> i64 {
        self.0["recent"].get(places::key(path)).and_then(Value::as_i64).unwrap_or(0)
    }
}

/// The object under `key`, made if it is missing or something else.
fn section<'a>(store: &'a mut Value, key: &str) -> &'a mut Map<String, Value> {
    if !store[key].is_object() {
        store[key] = json!({});
    }
    match &mut store[key] {
        Value::Object(map) => map,
        _ => unreachable!("made an object above"),
    }
}

async fn mark_opened(ctx: &ExtensionContext, path: &str) {
    let key = places::key(path);
    // The program is open by now; not remembering it is no reason to report a failure.
    let _ = sdk::update_store(ctx, LIBRARY, move |store| {
        let recent = section(store, "recent");
        recent.insert(key, json!(chrono::Utc::now().timestamp_millis()));
        while recent.len() > 20 {
            let oldest = recent.iter().min_by_key(|(_, at)| at.as_i64().unwrap_or(0)).map(|(key, _)| key.clone());
            let Some(oldest) = oldest else { break };
            recent.remove(&oldest);
        }
        Ok(())
    })
    .await;
}

fn clean_tags<'a>(tags: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut clean: Vec<String> = tags.map(|tag| ui::clean_line(tag, 60)).filter(|tag| !tag.is_empty()).collect();
    clean.sort_by_key(|tag| tag.to_lowercase());
    clean.dedup();
    clean.truncate(20);
    clean
}

fn passes(filter: &str, project: &Project, library: &Library, state: Option<&health::Health>) -> bool {
    let health = |test: fn(&health::Health) -> bool| state.is_some_and(test);
    if let Some(tag) = filter.strip_prefix("tag:") {
        return library.tags(&project.path).iter().any(|own| own == tag);
    }
    if let Some(folder) = filter.strip_prefix("folder:") {
        return project.folder == folder;
    }
    match filter {
        "favorites" => library.favorite(&project.path),
        "recent" => library.opened(&project.path) > 0,
        "needs-attention" => health(health::Health::needs_attention),
        "dirty" => health(|h| h.changed > 0),
        "ahead" => health(|h| h.ahead > 0),
        "behind" => health(|h| h.behind > 0),
        "no-upstream" => health(|h| h.upstream.is_none()),
        _ => true,
    }
}

/// The projects in the order and under the headings they are shown with.
fn arranged<'a>(mut projects: Vec<&'a Project>, library: &Library, filter: &str, preferences: &Value) -> Vec<(String, Vec<&'a Project>)> {
    let name = |p: &Project| (p.name.to_lowercase(), p.path.clone());
    projects.sort_by_cached_key(|p| (!library.favorite(&p.path), name(p)));
    if filter == "recent" {
        projects.sort_by_key(|p| std::cmp::Reverse(library.opened(&p.path)));
        return vec![("Recently Opened".into(), projects)];
    }
    if preferences["enableProjectsGrouping"] != true {
        return vec![("Repositories".into(), projects)];
    }
    let mut groups = Vec::new();
    if filter == "all" {
        if preferences["showRecentlyOpenedInList"] != false {
            let mut recent: Vec<&Project> = projects.iter().copied().filter(|p| library.opened(&p.path) > 0).collect();
            recent.sort_by_key(|p| std::cmp::Reverse(library.opened(&p.path)));
            recent.truncate(8);
            projects.retain(|p| !recent.iter().any(|r| r.path == p.path));
            groups.push(("Recently Opened".to_owned(), recent));
        }
        let (favorites, others): (Vec<_>, Vec<_>) = projects.into_iter().partition(|p| library.favorite(&p.path));
        groups.push(("Favorites".to_owned(), favorites));
        projects = others;
    }
    let mut folders: std::collections::BTreeMap<(String, &str), Vec<&Project>> = Default::default();
    for project in projects {
        folders.entry((project.folder.to_lowercase(), &project.folder)).or_default().push(project);
    }
    groups.extend(folders.into_iter().map(|((_, folder), list)| (folder.to_owned(), list)));
    groups.retain(|(_, list)| !list.is_empty());
    groups
}

fn app_name(preferences: &Value, key: &str, fallback: &str) -> String {
    App::chosen(preferences, key).map_or_else(|| fallback.to_owned(), |app| app.name)
}

/// The actions that open something, the preferred one first.
fn open_actions(view: &mut View, project: &Project, preferences: &Value) -> Vec<String> {
    let path = project.path.as_str();
    let usual = ["open-in-editor", "start-development", "open-in-terminal", "open-url", "open-git-remotes"];
    let first = ui::text(preferences, "primaryAction");
    let order = usual.iter().filter(|a| **a == first).chain(usual.iter().filter(|a| **a != first));
    let mut actions = Vec::new();
    for action in order {
        match *action {
            "open-in-editor" => actions.push(view.action(&format!("Open in {}", app_name(preferences, "editorApp", "Editor")), "editor", path)),
            "open-in-terminal" => actions.push(view.action(&format!("Open in {}", app_name(preferences, "terminalApp", "Terminal")), "terminal", path)),
            "start-development" => actions.push(view.action("Start Development", "develop", path)),
            "open-url" => {
                for (name, url) in project.addresses.iter().take(6) {
                    let title = if name == "local" { "Open in Browser".into() } else { format!("Open {} in Browser", ui::clean_line(name, 40)) };
                    actions.push(view.action(&title, "address", json!({"path": path, "url": url})));
                }
            }
            _ => {
                if let [remote] = project.remotes.as_slice() {
                    let title = format!("Open on {}", git::host_name(&remote.host));
                    actions.push(view.action(&title, "address", json!({"path": path, "url": remote.url})));
                }
                if !project.remotes.is_empty() {
                    let title = if project.remotes.len() == 1 { "Open Remote Page…" } else { "Open Git Remotes…" };
                    actions.push(view.action(title, "go", json!({"screen": "remotes", "path": path})));
                }
            }
        }
    }
    actions
}

fn row(view: &mut View, project: &Project, library: &Library, state: Option<&health::Health>, preferences: &Value, general: &[String]) -> Value {
    let path = project.path.as_str();
    let favorite = library.favorite(path);
    let mut actions = open_actions(view, project, preferences);
    let mut go = |title: &str, screen: &str| view.action(title, "go", json!({"screen": screen, "path": path}));
    actions.extend([
        go("Git Status", "status"),
        go("Git Commits", "commits"),
        go("Git Pull…", "pull"),
        go("Repo Statistics", "statistics"),
        go("Project Scripts", "scripts"),
        go("Manage Tags", "tags"),
        go("Project Settings", "config"),
        go("Details", "details"),
        go("Open With…", "with"),
    ]);
    actions.push(view.action(if favorite { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", path));
    actions.push(view.action("Write AI Brief…", "brief", path));
    actions.push(view.action(if cfg!(windows) { "Show in File Explorer" } else { "Show in Finder" }, "reveal", path));
    actions.push(view.action("Copy Path", "copy", json!({"text": path, "what": "Path"})));
    actions.push(view.action("Copy Name", "copy", json!({"text": project.name, "what": "Name"})));
    actions.extend_from_slice(general);
    let mut labels = Vec::new();
    if project.trouble {
        labels.push("settings file is broken".to_owned());
    }
    let tags = library.tags(path);
    labels.extend(tags.iter().take(3).cloned());
    if tags.len() > 3 {
        labels.push(format!("+{}", tags.len() - 3));
    }
    if preferences["showGitInfoInList"] != false {
        labels.extend(state.map(health::Health::labels).unwrap_or_default());
    }
    labels.push(places::display(&places::parent(path)));
    let mut row = ui::list_item(path, &project.name, &project.description, None, actions);
    row["props"]["icon"] = json!(if favorite { "Star" } else { "Folder" });
    row["props"]["accessories"] = labels.iter().map(|text| json!({"text": text})).collect();
    row
}

async fn list(ctx: &ExtensionContext, preferences: &Value, state: &mut Value, how: Load) -> CoreResult {
    let query = ui::text(state, "query").to_owned();
    let loaded = load(ctx, preferences, how).await?;
    let library = Library::read(ctx).await?;
    let mut filter = Some(ui::text(state, "filter")).filter(|f| !f.is_empty()).unwrap_or(ui::text(&library.0, "filter")).to_owned();
    let tags: BTreeSet<String> = loaded.projects.iter().flat_map(|p| library.tags(&p.path)).collect();
    let folders: BTreeSet<&str> = loaded.projects.iter().map(|p| p.folder.as_str()).collect();
    let mut options: Vec<(String, String)> = vec![("all".into(), "All".into()), ("favorites".into(), "Favorites".into()), ("recent".into(), "Recently Opened".into())];
    options.extend(HEALTH_FILTERS.iter().map(|(value, title)| ((*value).into(), (*title).into())));
    options.extend(tags.iter().map(|tag| (format!("tag:{tag}"), format!("Tag: {tag}"))));
    options.extend(folders.iter().map(|folder| (format!("folder:{folder}"), format!("Folder: {folder}"))));
    // A stored filter may name a tag or folder that is gone.
    if !options.iter().any(|(value, _)| *value == filter) {
        filter = "all".into();
    }
    state["filter"] = json!(filter);
    let by_health = HEALTH_FILTERS.iter().any(|(value, _)| *value == filter);
    let git = places::program("git").is_some();
    let wanted = by_health || preferences["showGitInfoInList"] != false;
    if wanted && git && (how != Load::Kept || state["checked"] != true) {
        health::check(ctx, loaded.projects.iter().map(|p| p.path.clone()).collect())?;
        state["checked"] = json!(true);
    }
    let (known, checking) = health::known();
    let health = |project: &Project| known.get(&project.path).and_then(Option::as_ref);

    let mut view = View::default();
    let mut general = vec![view.action("Refresh Repositories", "refresh", Value::Null)];
    if filter != "all" {
        general.push(view.action("Show All Repositories", "show-all", Value::Null));
    }
    if !loaded.missing {
        general.push(view.action("Reveal Projects Folder", "reveal-root", Value::Null));
    }
    general.push(view.action("Open Settings", "settings", Value::Null));
    if preferences["enableProjectsCaching"] == true {
        general.push(view.action("Clear Cache", "clear-cache", Value::Null));
    }
    let matching: Vec<&Project> = loaded
        .projects
        .iter()
        .filter(|p| passes(&filter, p, &library, health(p)))
        .filter(|p| {
            let text = format!("{} {} {} {}", p.name, p.description, p.path, library.tags(&p.path).join(" "));
            crate::search::contains(&query, &text)
        })
        .collect();
    let total = matching.len();
    let mut left = kit::PAGE;
    let mut rows = Vec::new();
    for (title, group) in arranged(matching, &library, &filter, preferences) {
        let shown: Vec<Value> = group.iter().take(left).map(|p| row(&mut view, p, &library, health(p), preferences, &general)).collect();
        left -= shown.len();
        if !shown.is_empty() {
            rows.push(ui::section(&format!("{title} ({})", group.len()), shown));
        }
    }
    if rows.is_empty() {
        let folder = places::display(&places::expand(ui::text(preferences, "projectsPath")).to_string_lossy());
        let (title, hint) = if loaded.missing {
            ("Projects folder not found", format!("{folder} does not exist. Choose the folder with your projects in the settings."))
        } else if loaded.projects.is_empty() {
            ("No repositories found", format!("There is no Git repository in {folder} within {} levels.", depth(preferences)))
        } else if by_health && !git {
            ("Git was not found", "Install Git, then restart Tezbar.".to_owned())
        } else if by_health && checking {
            ("Checking repositories…", "Matching ones appear here as Git answers.".to_owned())
        } else {
            ("No matching repositories", "Try other words or another filter.".to_owned())
        };
        rows.push(ui::empty("List.EmptyView", title, &hint, &general));
    }
    let dropdown = view.dropdown("Filter", &filter, "filter", options.iter().map(|(value, title)| (value.as_str(), title.as_str())));
    rows.insert(0, dropdown);
    let placeholder = if total > kit::PAGE { format!("Search {total} repositories…") } else { "Search repositories…".into() };
    let reply = kit::settled(view.finish(state, "Repositories", kit::list(&placeholder, rows, &general)));
    Ok(if how != Load::Kept && loaded.cut {
        kit::with_notice(reply, "Not everything was searched", "The projects folder is very large. Choose a narrower one or fewer levels.", false)
    } else if how != Load::Kept && wanted && !git && !loaded.projects.is_empty() {
        kit::with_notice(reply, "Git was not found", "Repositories open as usual; status and history need Git.", false)
    } else {
        reply
    })
}

fn detail(view: View, state: &mut Value, title: &str, markdown: &str, actions: &[String], back: &str) -> Value {
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    kit::settled(view.finish(state, title, root))
}

fn field(kind: &str, id: &str, title: &str, value: &str, hint: &str) -> Value {
    ui::node(kind, json!({"id": id, "title": title, "defaultValue": value, "placeholder": hint}), vec![])
}

async fn screen(ctx: &ExtensionContext, preferences: &Value, state: &mut Value, now: Value) -> CoreResult {
    let path = ui::text(&now, "path").to_owned();
    let query = ui::text(state, "query").to_owned();
    let kind = ui::text(&now, "screen");
    let mut view = View::default();
    let back = view.callback("back", Value::Null);
    if kind == "with" {
        let root = kit::app_picker(ctx, &mut view, &path, &query).await;
        return Ok(kit::settled(view.finish(state, "Open With", root)));
    }
    let project = project(preferences, &path).await?;
    let title = |what: &str| format!("{} – {what}", ui::clean_line(&project.name, 100));
    let searchable = |mut root: Value| {
        root["props"]["backActionId"] = json!(back);
        root
    };
    match kind {
        "remotes" => {
            let rows = project.remotes.iter().map(|remote| {
                let pages = std::iter::once(("Repository", remote.url.clone())).chain(git::pages(remote));
                let rows = pages
                    .filter(|(name, _)| crate::search::contains(&query, name))
                    .map(|(name, url)| {
                        let open = view.action("Open in Browser", "address", json!({"path": path, "url": url}));
                        let copy = view.action("Copy Link", "copy", json!({"text": url, "what": "Link"}));
                        ui::list_item(&url, name, &url, None, vec![open, copy])
                    })
                    .collect();
                ui::section(&format!("{} ({})", git::host_name(&remote.host), remote.name), rows)
            });
            let rows = rows.collect();
            let root = searchable(kit::list("Search pages…", rows, &[]));
            Ok(kit::settled(view.finish(state, &title("Remotes"), root)))
        }
        "status" => {
            let (page, health) = pages::status(&project).await;
            if let Some(health) = health {
                health::update(&path, health);
            }
            let actions = [view.action("Refresh", "again", Value::Null), view.action("Copy Path", "copy", json!({"text": path, "what": "Path"}))];
            let mut actions = actions.to_vec();
            actions.extend(open_actions(&mut view, &project, preferences));
            Ok(detail(view, state, &title("Status"), &page, &actions, &back))
        }
        "statistics" => {
            let page = pages::statistics(&project).await;
            let actions = [view.action("Refresh", "again", Value::Null)];
            Ok(detail(view, state, &title("Statistics"), &page, &actions, &back))
        }
        "pull" => {
            let output = now["output"].as_str().map(|text| (now["worked"] == true, text));
            let (page, health) = pages::pull(&project, output).await;
            let mut actions = Vec::new();
            if let Some(health) = health {
                if health.upstream.is_some() {
                    actions.push(view.action("Pull Latest Changes", "pull", json!({"path": path, "changed": health.changed})));
                }
                health::update(&path, health);
            }
            actions.push(view.action("Refresh", "again", Value::Null));
            actions.extend(open_actions(&mut view, &project, preferences));
            Ok(detail(view, state, &title("Pull"), &page, &actions, &back))
        }
        "commits" => {
            let branch = ui::text(&now, "branch");
            let refresh = view.action("Refresh", "again", Value::Null);
            let (found, branches) = tokio::join!(pages::commits(&path, branch), pages::branches(&path));
            let mut rows = match found {
                Err(reason) => vec![ui::empty("List.EmptyView", "Could not read the commits", &ui::clean_line(&reason, 500), std::slice::from_ref(&refresh))],
                Ok(found) if found.is_empty() => vec![ui::empty("List.EmptyView", "No commits yet", "", std::slice::from_ref(&refresh))],
                Ok(found) => {
                    let mut rows = Vec::new();
                    for commit in found.iter().filter(|c| crate::search::contains(&query, &format!("{} {} {}", c.subject, c.author, c.hash))) {
                        let actions = vec![
                            view.action("Show Commit", "go", json!({"screen": "commit", "path": path, "hash": commit.hash})),
                            view.action("Copy Commit Hash", "copy", json!({"text": commit.hash, "what": "Hash"})),
                            view.action("Copy Subject", "copy", json!({"text": commit.subject, "what": "Subject"})),
                        ];
                        let when = format!("{}  {}", commit.short, commit.date);
                        let subject = if commit.subject.trim().is_empty() { "(no message)" } else { &commit.subject };
                        rows.push(ui::list_item(&commit.hash, &ui::clean_line(subject, 200), &ui::clean_line(&commit.author, 80), Some(&when), actions));
                    }
                    if rows.is_empty() {
                        rows.push(ui::empty("List.EmptyView", "No matching commits", "Only the last 50 are searched.", std::slice::from_ref(&refresh)));
                    }
                    rows
                }
            };
            let options = std::iter::once(("HEAD", "Checked Out")).chain(branches.iter().map(|full| (full.as_str(), pages::branch_title(full))));
            let selected = if branch.is_empty() { "HEAD" } else { branch };
            rows.insert(0, view.dropdown("Branch", selected, "branch", options));
            let root = searchable(kit::list("Search the last 50 commits…", rows, &[refresh]));
            Ok(kit::settled(view.finish(state, &title("Commits"), root)))
        }
        "commit" => {
            let hash = ui::text(&now, "hash");
            let (page, message) = pages::commit(&project, hash).await?;
            let mut actions = vec![
                view.action("Copy Commit Hash", "copy", json!({"text": hash, "what": "Hash"})),
                view.action("Copy Message", "copy", json!({"text": message, "what": "Message"})),
            ];
            if let Some(remote) = project.remotes.iter().find(|r| ["github", "gitlab"].iter().any(|h| r.host.contains(h))) {
                let middle = if remote.host.contains("gitlab") { "-/commit" } else { "commit" };
                actions.push(view.action("Open in Browser", "address", json!({"path": path, "url": format!("{}/{middle}/{hash}", remote.url)})));
            }
            Ok(detail(view, state, &title("Commit"), &page, &actions, &back))
        }
        "scripts" => {
            let folder = path.clone();
            let found = tokio::task::spawn_blocking(move || scripts::list(&folder)).await.map_err(|e| e.to_string())?;
            let mut groups: Vec<(&str, Vec<Value>)> = Vec::new();
            let matching = found.iter().filter(|s| crate::search::contains(&query, &format!("{} {}", s.name, s.source)));
            for script in matching.take(kit::PAGE) {
                let command = script.command();
                let run = json!({"path": path, "name": script.name, "source": script.source});
                let actions = vec![view.action("Run Script", "run", run), view.action("Copy Command", "copy", json!({"text": command, "what": "Command"}))];
                let mut row = ui::list_item(&format!("{}:{}", script.source, script.name), &script.name, &command, None, actions);
                row["props"]["icon"] = json!("Terminal");
                match groups.iter_mut().find(|(source, _)| *source == script.source) {
                    Some((_, rows)) => rows.push(row),
                    None => groups.push((script.source, vec![row])),
                }
            }
            let rows = if groups.is_empty() {
                let hint = "Looked in package.json, Makefile, justfile and Taskfile.yml.";
                vec![ui::empty("List.EmptyView", "No scripts found", hint, &[])]
            } else {
                groups.into_iter().map(|(source, rows)| ui::section(source, rows)).collect()
            };
            Ok(kit::settled(view.finish(state, &title("Scripts"), searchable(kit::list("Search scripts…", rows, &[])))))
        }
        "run" => {
            let run = now["run"].as_u64().and_then(scripts::find).ok_or("That run is no longer available")?;
            let end = run.end();
            let output = run.output();
            let status = match &end {
                None => "Running…".to_owned(),
                Some(Ok(0)) => "Finished".to_owned(),
                Some(Ok(code)) => format!("Ended with code {code}"),
                Some(Err(reason)) => ui::escape_markdown(reason),
            };
            let command = ui::text(&now, "command");
            let page = format!("# {}\n\n**{status}**\n\n{}", ui::escape_markdown(command), kit::fence("", if output.trim().is_empty() { "(no output)" } else { &output }));
            let copy = view.action("Copy Output", "copy", json!({"text": output, "what": "Output"}));
            let first = if end.is_none() {
                view.action("Stop", "stop", now["run"].clone())
            } else {
                view.action("Run Again", "run", json!({"path": path, "name": now["name"], "source": now["source"], "again": true}))
            };
            let actions = [first, copy, view.action("Copy Command", "copy", json!({"text": command, "what": "Command"}))];
            let mut reply = detail(view, state, &title("Script"), &page, &actions, &back);
            if end.is_none() {
                reply["refreshMs"] = json!(700);
                // The app takes no interval from a reply, so ask for the next drawing.
                let session = ctx.clone();
                let _ = ctx.spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
                    let _ = session.invalidate();
                });
            }
            Ok(reply)
        }
        "tags" => {
            let library = Library::read(ctx).await?;
            let own = library.tags(&path);
            let known = library.0["tags"].as_object().into_iter().flatten().flat_map(|(_, list)| list.as_array().into_iter().flatten());
            let options = clean_all(known.filter_map(Value::as_str))
                .into_iter()
                .map(|tag| ui::node("Form.TagPicker.Item", json!({"value": tag, "title": tag}), vec![]))
                .collect();
            let save = view.submit("Save Tags", "save-tags", path.as_str());
            let fields = vec![
                ui::node("Form.TagPicker", json!({"id": "tags", "title": "Tags", "defaultValue": own}), options),
                field("Form.TextField", "newTags", "New Tags", "", "client, internal, open source"),
            ];
            let root = ui::node("Form", json!({"actionIds": [save], "backActionId": back}), fields);
            Ok(kit::settled(view.finish(state, &title("Tags"), root)))
        }
        "config" => {
            let mut actions = Vec::new();
            let page = match config::read(&path) {
                None => {
                    actions.push(view.action("Create Settings", "go", json!({"screen": "config-form", "path": path})));
                    "This project has no settings file. With one you can give it a name, a description and web addresses, and choose what Start Development opens.\n\nThe file is `.raycast/repository-manager.json` inside the project.".to_owned()
                }
                Some(found) => {
                    let mut page = format!("**File:** {}\n\n", ui::escape_markdown(&places::display(&found.path.to_string_lossy())));
                    match &found.data {
                        Ok(data) => {
                            actions.push(view.action("Edit Settings", "go", json!({"screen": "config-form", "path": path})));
                            let text = serde_json::to_string_pretty(data).unwrap_or_default();
                            page += &format!("The file is valid.\n\n{}", kit::fence("json", &ui::bounded(&text, 20_000)));
                        }
                        Err(reason) => page += &format!("The file cannot be used: {}\n\nCorrect it in the editor, then refresh.", ui::escape_markdown(reason)),
                    }
                    let file = json!({"path": path, "file": found.path});
                    actions.push(view.action("Open File in Editor", "config-open", file));
                    if found.old && !config::path(&path).exists() {
                        page += "\n\nIt still has the name used by an earlier version.";
                        actions.push(view.action("Rename to repository-manager.json", "config-rename", path.as_str()));
                    }
                    actions.push(view.action("Delete Settings File…", "config-delete", path.as_str()));
                    page
                }
            };
            actions.push(view.action("Refresh", "again", Value::Null));
            Ok(detail(view, state, &title("Project Settings"), &page, &actions, &back))
        }
        "config-form" => {
            let data = config::read(&path).map_or(Ok(Map::new()), |found| found.data)?;
            let new = data.is_empty();
            let data = Value::Object(data);
            let apps = |name: &str| data["developmentCommand"]["apps"].as_array().is_some_and(|list| list.iter().any(|app| app == name));
            let checkbox = |id: &str, label: &str, on: bool| ui::node("Form.Checkbox", json!({"id": id, "label": label, "defaultValue": on}), vec![]);
            let development: Vec<&str> = data["developmentCommand"]["urls"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let save = view.submit("Save Settings", "config-save", path.as_str());
            let fields = vec![
                field("Form.TextField", "name", "Name", if new { &project.name } else { ui::text(&data, "name") }, "Name in the list"),
                field("Form.TextArea", "description", "Description", ui::text(&data, "description"), "Shown next to the name"),
                field("Form.TextArea", "urls", "URLs", &config::url_text(&data), "local={project}.test"),
                field("Form.TextArea", "dynamicUrlElements", "Dynamic Placeholders", &config::placeholder_text(&data), "env=staging"),
                checkbox("openInEditor", "Start Development opens the editor", new || apps("editor")),
                checkbox("openInTerminal", "Start Development opens the terminal", apps("terminal")),
                field("Form.TextArea", "developmentUrls", "Development URLs", &development.join("\n"), "{urls.local}"),
                ui::node("Form.Description", json!({"text": "One name=value pair per line. {project} stands for the project name, and {name} for a dynamic placeholder."}), vec![]),
            ];
            let root = ui::node("Form", json!({"actionIds": [save], "backActionId": back}), fields);
            Ok(kit::settled(view.finish(state, &title("Project Settings"), root)))
        }
        "brief" => {
            let text = ui::text(&now, "text");
            let actions = [
                view.action("Copy Brief", "copy", json!({"text": text, "what": "Brief"})),
                view.action("Write Again…", "brief", json!({"path": path, "again": true})),
                view.action("Copy What Was Sent", "copy", json!({"text": now["context"], "what": "Text"})),
            ];
            Ok(detail(view, state, &title("AI Brief"), text, &actions, &back))
        }
        _ => {
            let library = Library::read(ctx).await?;
            let mut page = format!("# {}\n\n", ui::escape_markdown(&project.name));
            let mut line = |name: &str, value: &str| page += &format!("- **{name}:** {}\n", ui::escape_markdown(value));
            line("Path", &places::display(&path));
            for (name, value) in [("Description", project.description.as_str()), ("Tags", &library.tags(&path).join(", "))] {
                if !value.is_empty() {
                    line(name, value);
                }
            }
            line("Favorite", if library.favorite(&path) { "yes" } else { "no" });
            for (name, url) in &project.addresses {
                line(&format!("Address {}", ui::escape_markdown(&ui::clean_line(name, 60))), url);
            }
            for remote in &project.remotes {
                line(&format!("Remote {}", ui::escape_markdown(&remote.name)), &remote.url);
            }
            let start = config::development(&project.name, &project.config, &project.addresses);
            let mut opens = Vec::new();
            opens.extend(start.editor.then(|| "editor".to_owned()));
            opens.extend(start.terminal.then(|| "terminal".to_owned()));
            opens.extend(start.urls);
            line("Start Development opens", &if opens.is_empty() { "nothing".to_owned() } else { opens.join(", ") });
            let mut actions = open_actions(&mut view, &project, preferences);
            actions.push(view.action("Copy Path", "copy", json!({"text": path, "what": "Path"})));
            Ok(detail(view, state, &title("Details"), &page, &actions, &back))
        }
    }
}

fn clean_all<'a>(tags: impl Iterator<Item = &'a str>) -> Vec<String> {
    tags.map(str::to_owned).collect::<BTreeSet<_>>().into_iter().take(300).collect()
}

/// Rows can be searched, forms and pages keep what is on screen.
fn is_list(state: &Value) -> bool {
    let top = state["stack"].as_array().and_then(|stack| stack.last());
    top.is_none_or(|now| matches!(ui::text(now, "screen"), "with" | "remotes" | "commits" | "scripts"))
}

fn is_running(state: &Value) -> bool {
    state["stack"].as_array().and_then(|stack| stack.last()).is_some_and(|now| now["screen"] == "run")
}

async fn render(ctx: &ExtensionContext, preferences: &Value, state: &mut Value, how: Load) -> CoreResult {
    match state["stack"].as_array().and_then(|stack| stack.last()).cloned() {
        Some(now) => screen(ctx, preferences, state, now).await,
        None => list(ctx, preferences, state, how).await,
    }
}

/// Opens a screen; `again` puts it in the place of the current one.
fn push(state: &mut Value, now: Value, again: bool) {
    if !state["stack"].is_array() {
        state["stack"] = json!([]);
    }
    if let Some(stack) = state["stack"].as_array_mut() {
        if again {
            stack.pop();
        }
        stack.push(now);
    }
    state["query"] = json!("");
}

fn pop(state: &mut Value) {
    if let Some(stack) = state["stack"].as_array_mut() {
        stack.pop();
    }
    state["query"] = json!("");
}

fn chosen(preferences: &Value, key: &str, what: &str) -> Result<App, String> {
    App::chosen(preferences, key).ok_or_else(|| format!("Choose your {what} in the extension settings"))
}

async fn open_address(ctx: &ExtensionContext, preferences: &Value, url: &str) -> Result<(), String> {
    let url = tezbar_port_kit::web::safe_link(url).ok_or("That link cannot be opened")?;
    if let Some(browser) = App::chosen(preferences, "browserApp") {
        if let Ok(program) = browser.find(ctx).await {
            return launch::open_with(ctx, &url, &program).await;
        }
    }
    // The chosen browser is not installed: the usual one is better than none.
    ui::open_url(ctx, &url).await.map(drop)
}

async fn opened(ctx: &ExtensionContext, path: &str, message: &str) -> CoreResult {
    mark_opened(ctx, path).await;
    kit::hide(ctx).await;
    Ok(ui::hud(message))
}

/// Opens everything a project needs. One part that fails does not stop the others.
async fn develop(ctx: &ExtensionContext, preferences: &Value, path: &str) -> CoreResult {
    let project = project(preferences, path).await?;
    let plan = config::development(&project.name, &project.config, &project.addresses);
    let mut problems = Vec::new();
    let mut done = 0;
    let mut note = |result: Result<(), String>| match result {
        Ok(()) => done += 1,
        Err(reason) => problems.push(reason),
    };
    if plan.terminal {
        note(match chosen(preferences, "terminalApp", "terminal") {
            Ok(app) => launch::open_terminal(ctx, &app, path).await,
            Err(reason) => Err(reason),
        });
    }
    for url in plan.urls.iter().take(10) {
        note(open_address(ctx, preferences, url).await);
    }
    // The editor comes last, so that it ends up in front.
    if plan.editor {
        note(match chosen(preferences, "editorApp", "editor") {
            Ok(app) => launch::open_in(ctx, &app, path).await,
            Err(reason) => Err(reason),
        });
    }
    match (done, problems.is_empty()) {
        (0, true) => Err("This project's settings name nothing to open. Edit them under Project Settings.".into()),
        (0, false) => Err(problems.join("\n")),
        (_, true) => opened(ctx, path, "Development started").await,
        (_, false) => {
            mark_opened(ctx, path).await;
            Ok(ui::toast("Some parts did not open", &problems.join("\n"), false))
        }
    }
}

async fn write_brief(ctx: &ExtensionContext, preferences: &Value, state: &mut Value, data: &Value) -> CoreResult {
    let path = data.as_str().unwrap_or_else(|| ui::text(data, "path"));
    let project = project(preferences, path).await?;
    let context = pages::brief_context(&project, &Library::read(ctx).await?.tags(path)).await?;
    let size = context.len().div_ceil(1024);
    let ask = format!(
        "{size} KB of text from {} goes to the AI service set up in Tezbar: recent commit messages, uncommitted changes and the names of new files.",
        project.name
    );
    if !kit::confirm(ctx, "Send repository details to AI?", &ask, "Send").await? {
        return Ok(sdk::unchanged());
    }
    let answer = ctx.host("host.ai.ask", json!({"prompt": pages::brief_prompt(&context), "options": {}})).await?;
    let text = answer.as_str().or_else(|| answer["text"].as_str()).map(str::trim).unwrap_or_default();
    if text.is_empty() {
        return Err("The AI service gave no answer. Try again.".into());
    }
    let page = json!({"screen": "brief", "path": path, "text": ui::bounded(text, 60_000), "context": context});
    push(state, page, data["again"] == true);
    render(ctx, preferences, state, Load::Kept).await
}

async fn pull(ctx: &ExtensionContext, preferences: &Value, state: &mut Value, data: &Value) -> CoreResult {
    let path = ui::text(data, "path");
    let detail = match data["changed"].as_u64().unwrap_or(0) {
        0 => "New commits from the upstream branch are merged into the current one.".to_owned(),
        n => format!("There are {n} local changes. Git stops if the new commits touch the same files."),
    };
    if !kit::confirm(ctx, &format!("Pull into {}?", places::name(Path::new(path))), &detail, "Pull").await? {
        return Ok(sdk::unchanged());
    }
    let (worked, output) = match git::run(path, &["pull"], Duration::from_secs(180)).await {
        Ok(output) => (true, format!("{}\n{}", output.stdout.trim(), output.stderr.trim()).trim().to_owned()),
        Err(reason) => (false, reason),
    };
    let output = ui::bounded(if output.is_empty() { "Git printed nothing." } else { &output }, 60_000);
    push(state, json!({"screen": "pull", "path": path, "worked": worked, "output": output}), true);
    let reply = render(ctx, preferences, state, Load::Kept).await?;
    Ok(if worked {
        kit::with_notice(reply, "Pull finished", "", true)
    } else {
        kit::with_notice(reply, "Pull failed", "Git's explanation is shown on the page.", false)
    })
}

async fn run_script(ctx: &ExtensionContext, preferences: &Value, state: &mut Value, data: &Value) -> CoreResult {
    let path = ui::text(data, "path").to_owned();
    let folder = path.clone();
    let found = tokio::task::spawn_blocking(move || scripts::list(&folder)).await.map_err(|e| e.to_string())?;
    let script = found
        .into_iter()
        .find(|s| s.name == ui::text(data, "name") && s.source == ui::text(data, "source"))
        .ok_or("That script is no longer in the project")?;
    let run = scripts::start(ctx, &path, &script)?;
    let page = json!({"screen": "run", "path": path, "run": run, "command": script.command(), "name": script.name, "source": script.source});
    push(state, page, data["again"] == true);
    render(ctx, preferences, state, Load::Kept).await
}

async fn delete_config(ctx: &ExtensionContext, path: &str) -> Result<bool, String> {
    let Some(found) = config::read(path) else { return Err("The settings file is already gone".into()) };
    let shown = places::display(&found.path.to_string_lossy());
    if !kit::confirm(ctx, "Delete the project's settings file?", &shown, "Delete").await? {
        return Ok(false);
    }
    std::fs::remove_file(&found.path).map_err(|e| format!("Could not delete {shown}: {e}"))?;
    Ok(true)
}

async fn save_tags(ctx: &ExtensionContext, path: &str, form: &Value) -> Result<(), String> {
    let picked = form["tags"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let tags = clean_tags(picked.chain(ui::text(form, "newTags").split(',')));
    let key = places::key(path);
    sdk::update_store(ctx, LIBRARY, move |store| {
        let all = section(store, "tags");
        if tags.is_empty() {
            all.remove(&key);
        } else {
            all.insert(key, json!(tags));
        }
        Ok(())
    })
    .await
    .map(drop)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let preferences = &payload["preferences"];
    match op {
        "extension:run-command" => {
            *state = json!({"query": ui::text(payload, "searchText"), "stack": []});
            return render(ctx, preferences, state, Load::Stored).await;
        }
        "extension:search-text-changed" if is_list(state) => {
            state["query"] = json!(ui::text(payload, "searchText"));
            return render(ctx, preferences, state, Load::Kept).await;
        }
        "extension:refresh-session" if is_running(state) || state["stack"].as_array().is_none_or(Vec::is_empty) => {
            return render(ctx, preferences, state, Load::Kept).await;
        }
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let Some((verb, data)) = ui::route(state, payload) else {
        return render(ctx, preferences, state, Load::Kept).await;
    };
    let path = data.as_str().unwrap_or_else(|| ui::text(&data, "path"));
    let form = &payload["formValues"];
    let mut how = Load::Kept;
    let mut notice = None;
    match verb.as_str() {
        "editor" => {
            launch::open_in(ctx, &chosen(preferences, "editorApp", "editor")?, path).await?;
            return opened(ctx, path, "Opened in the editor").await;
        }
        "terminal" => {
            launch::open_terminal(ctx, &chosen(preferences, "terminalApp", "terminal")?, path).await?;
            return opened(ctx, path, "Opened in the terminal").await;
        }
        "with-app" => {
            launch::open_with(ctx, path, ui::text(&data, "app")).await?;
            return opened(ctx, path, "Opened").await;
        }
        "address" => {
            open_address(ctx, preferences, ui::text(&data, "url")).await?;
            return opened(ctx, path, "Opened in the browser").await;
        }
        "develop" => return develop(ctx, preferences, path).await,
        "copy" => return ui::copy_text(ctx, ui::text(&data, "text"), &format!("{} copied", ui::text(&data, "what"))).await,
        "reveal" => return kit::reveal(ctx, path).await,
        "reveal-root" => return kit::reveal(ctx, &places::expand(ui::text(preferences, "projectsPath")).to_string_lossy()).await,
        "settings" => return kit::open_settings(ctx).await,
        "brief" => return write_brief(ctx, preferences, state, &data).await,
        "pull" => return pull(ctx, preferences, state, &data).await,
        "run" => return run_script(ctx, preferences, state, &data).await,
        "stop" => {
            if let Some(run) = data.as_u64().and_then(scripts::find) {
                run.stop();
            }
        }
        "go" => push(state, data.clone(), false),
        "back" => {
            // A script belongs to its page: nobody could stop it from anywhere else.
            let top = state["stack"].as_array().and_then(|stack| stack.last()).filter(|_| is_running(state));
            if let Some(run) = top.and_then(|now| now["run"].as_u64()).and_then(scripts::find) {
                run.stop();
            }
            pop(state);
        }
        "refresh" => how = Load::Fresh,
        "clear-cache" => {
            sdk::update_store(ctx, CACHE, |saved| {
                *saved = json!({});
                Ok(())
            })
            .await?;
            how = Load::Fresh;
            notice = Some("Cache cleared");
        }
        "filter" | "show-all" => {
            let filter = if verb == "filter" { ui::text(form, "value").to_owned() } else { "all".to_owned() };
            state["filter"] = json!(filter);
            sdk::update_store(ctx, LIBRARY, move |store| {
                store["filter"] = json!(filter);
                Ok(())
            })
            .await?;
        }
        "branch" => {
            let top = state["stack"].as_array_mut().and_then(|stack| stack.last_mut());
            if let Some(now) = top {
                now["branch"] = json!(ui::text(form, "value"));
            }
        }
        "favorite" => {
            let key = places::key(path);
            sdk::update_store(ctx, LIBRARY, move |store| {
                let favorites = section(store, "favorites");
                if favorites.remove(&key).is_none() {
                    favorites.insert(key, json!(true));
                }
                Ok(())
            })
            .await?;
        }
        "save-tags" => {
            save_tags(ctx, path, form).await?;
            pop(state);
            notice = Some("Tags saved");
        }
        "config-open" => {
            launch::open_in(ctx, &chosen(preferences, "editorApp", "editor")?, ui::text(&data, "file")).await?;
            return opened(ctx, path, "Opened in the editor").await;
        }
        "config-save" => {
            let old = config::read(path).map_or(Ok(Map::new()), |found| found.data)?;
            match config::edited(old, form).and_then(|data| config::save(path, &data)) {
                Err(reason) => return Ok(ui::toast("Settings not saved", &reason, false)),
                Ok(()) => {
                    pop(state);
                    how = Load::Stored;
                    notice = Some("Settings saved");
                }
            }
        }
        "config-rename" => {
            let found = config::read(path).ok_or("The settings file is gone")?;
            config::rename_old(&found, path)?;
            notice = Some("File renamed");
        }
        "config-delete" => {
            if !delete_config(ctx, path).await? {
                return Ok(sdk::unchanged());
            }
            how = Load::Stored;
            notice = Some("Settings file deleted");
        }
        _ => {}
    }
    if how == Load::Stored && state["stack"].as_array().is_some_and(|stack| !stack.is_empty()) {
        // A page is on top; the list below still has to learn about the new settings.
        load(ctx, preferences, how).await?;
    }
    let reply = render(ctx, preferences, state, how).await?;
    Ok(match notice {
        Some(title) => kit::with_notice(reply, title, "", true),
        None => reply,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(folder: &str, name: &str) -> Project {
        Project { name: name.into(), folder: folder.into(), path: format!("/code/{folder}/{name}"), ..Project::default() }
    }

    fn library(value: Value) -> Library {
        Library(value)
    }

    #[test]
    fn groups_put_recent_and_favorite_projects_first() {
        let projects = [project("b", "Zed"), project("b", "apple"), project("А", "x"), project("b", "star"), project("b", "now")];
        let key = |p: &Project| places::key(&p.path);
        let library = library(json!({"favorites": {key(&projects[3]): true, key(&projects[4]): true}, "recent": {key(&projects[4]): 5}}));
        let names = |filter: &str, preferences: Value| -> Vec<(String, Vec<String>)> {
            let shown = projects.iter().filter(|p| passes(filter, p, &library, None)).collect();
            let groups = arranged(shown, &library, filter, &preferences);
            groups.into_iter().map(|(title, list)| (title, list.iter().map(|p| p.name.clone()).collect())).collect()
        };
        let on = json!({"enableProjectsGrouping": true});
        let expected = [("Recently Opened", vec!["now"]), ("Favorites", vec!["star"]), ("b", vec!["apple", "Zed"]), ("А", vec!["x"])];
        let expected: Vec<(String, Vec<String>)> = expected.into_iter().map(|(t, l)| (t.into(), l.into_iter().map(str::to_owned).collect())).collect();
        assert_eq!(names("all", on.clone()), expected);
        assert_eq!(names("folder:b", on.clone())[0].1, ["now", "star", "apple", "Zed"]);
        assert_eq!(names("favorites", on).len(), 1);
        assert_eq!(names("all", json!({"enableProjectsGrouping": false}))[0].1.len(), 5);
        let quiet = json!({"enableProjectsGrouping": true, "showRecentlyOpenedInList": false});
        assert_eq!(names("all", quiet)[0], ("Favorites".to_owned(), vec!["now".to_owned(), "star".to_owned()]));
    }

    #[test]
    fn health_filters_need_a_known_state() {
        let one = project("a", "b");
        let clean = health::Health { upstream: Some("origin/x".into()), ..Default::default() };
        let library = library(Value::Null);
        assert!(!passes("needs-attention", &one, &library, None));
        assert!(!passes("needs-attention", &one, &library, Some(&clean)));
        assert!(passes("no-upstream", &one, &library, Some(&health::Health::default())));
        assert!(passes("behind", &one, &library, Some(&health::Health { behind: 1, ..clean })));
    }

    #[test]
    fn tags_are_cleaned() {
        assert_eq!(clean_tags(["b", " a ", "", "b", "Клиент\n1"].into_iter()), ["a", "b", "Клиент 1"]);
        assert_eq!(clean_tags(std::iter::once("я".repeat(200).as_str()))[0].len(), 60);
    }

    #[test]
    fn the_scan_depth_has_sane_limits() {
        for (text, expected) in [("", 3), ("abc", 3), ("0", 3), ("-1", 3), ("5", 5), ("9999", 10)] {
            assert_eq!(depth(&json!({"maxScanningLevels": text})), expected, "{text}");
        }
    }

    #[test]
    fn damaged_storage_is_replaced_where_needed() {
        let mut store = json!({"recent": [1, 2]});
        section(&mut store, "recent").insert("a".into(), json!(1));
        assert_eq!(store, json!({"recent": {"a": 1}}));
    }

    #[test]
    fn settings_errors_do_not_hide_a_project() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join(".raycast")).unwrap();
        std::fs::write(temp.path().join(".raycast/repository-manager.json"), "{oops").unwrap();
        let found = Project::read(temp.path().to_str().unwrap(), "{project}.test");
        assert!(found.trouble && !found.name.is_empty());
    }
}
