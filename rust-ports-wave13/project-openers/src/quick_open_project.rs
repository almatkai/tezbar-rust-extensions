//! Quick Open Project: folders found below the configured paths, the often used ones first.
use crate::launch::{self, App};
use crate::{git, kit, places, search};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const MOST_PROJECTS: usize = 5_000;
const MOST_ENTRIES: usize = 20_000;
const LONGEST_SCAN: Duration = Duration::from_secs(10);
/// How deep `**` goes.
const DEEPEST: usize = 6;
/// Never searched by `**`: large, and never where projects live.
const HEAVY: &[&str] = &["node_modules", "target", "bower_components", "__pycache__", "$RECYCLE.BIN", "System Volume Information"];
const STORE: &str = "frecency";
const REMEMBERED: usize = 300;
/// In milliseconds, like every time stored here.
const DAY: i64 = 86_400_000;

#[derive(Clone, Debug, PartialEq)]
struct Project {
    name: String,
    path: String,
}

#[derive(Debug, Default)]
struct Scan {
    projects: Vec<Project>,
    /// Configured folders that do not exist.
    missing: Vec<String>,
    /// The scan stopped at one of its limits.
    cut: bool,
}

/// One part of a configured path.
enum Part {
    Plain(String),
    /// The name as written, and its meaning as a pattern.
    Pattern(String, regex::Regex),
    AnyDepth,
}

/// `*`, `?`, `[abc]`, `[!abc]` and `{a,b}` in one folder name.
fn pattern(text: &str) -> Option<regex::Regex> {
    let mut out = String::from("^");
    let mut chars = text.chars().peekable();
    let mut braces = 0;
    while let Some(c) = chars.next() {
        match c {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            '[' => {
                let negated = chars.next_if(|c| matches!(c, '!' | '^')).is_some();
                out.push_str(if negated { "[^" } else { "[" });
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == ']' {
                        closed = true;
                        break;
                    }
                    if matches!(c, '[' | '\\' | '&' | '~' | '^') {
                        out.push('\\');
                    }
                    out.push(c);
                }
                if !closed {
                    return None;
                }
                out.push(']');
            }
            '{' => {
                braces += 1;
                out.push_str("(?:");
            }
            '}' if braces > 0 => {
                braces -= 1;
                out.push(')');
            }
            ',' if braces > 0 => out.push('|'),
            c => out.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    out.push('$');
    regex::RegexBuilder::new(&out).case_insensitive(cfg!(windows)).size_limit(256 * 1024).build().ok()
}

/// The folder a configured path starts in, and the parts to follow from there. Whatever the path
/// leads to holds the projects, hence the final `*`.
fn plan(raw: &str) -> (PathBuf, Vec<Part>) {
    let mut start = PathBuf::new();
    let mut parts = Vec::new();
    for component in places::expand(raw).components() {
        let std::path::Component::Normal(name) = component else {
            start.push(component);
            continue;
        };
        let name = name.to_string_lossy();
        let part = if name == "**" {
            Part::AnyDepth
        } else {
            Some(name.contains(['*', '?', '[', '{']))
                .filter(|wild| *wild)
                .and_then(|_| pattern(&name))
                .map_or_else(|| Part::Plain(name.to_string()), |regex| Part::Pattern(name.to_string(), regex))
        };
        match part {
            Part::Plain(name) if parts.is_empty() => start.push(name),
            part => parts.push(part),
        }
    }
    parts.extend(pattern("*").map(|regex| Part::Pattern("*".into(), regex)));
    (start, parts)
}

struct Scanner {
    workspaces: bool,
    seen: HashSet<String>,
    entries: usize,
    deadline: Instant,
    scan: Scan,
}

impl Scanner {
    fn spent(&mut self) -> bool {
        if self.entries >= MOST_ENTRIES || self.scan.projects.len() >= MOST_PROJECTS || Instant::now() >= self.deadline {
            self.scan.cut = true;
        }
        self.scan.cut
    }

    /// What is in a folder, by name.
    fn children(&mut self, folder: &Path) -> Vec<(String, PathBuf, std::fs::FileType)> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            self.entries += 1;
            if self.spent() {
                break;
            }
            if let (Ok(name), Ok(kind)) = (entry.file_name().into_string(), entry.file_type()) {
                found.push((name, entry.path(), kind));
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found
    }

    fn walk(&mut self, at: &Path, parts: &[Part]) {
        if self.spent() {
            return;
        }
        let Some((part, rest)) = parts.split_first() else { return self.add(at) };
        match part {
            Part::Plain(name) => {
                let next = at.join(name);
                if next.exists() {
                    self.walk(&next, rest);
                }
            }
            // A folder may really be called "[old]".
            Part::Pattern(text, _) if text != "*" && at.join(text).exists() => self.walk(&at.join(text), rest),
            Part::Pattern(text, regex) => {
                for (name, path, _) in self.children(at) {
                    let hidden = name.starts_with('.') && !text.starts_with('.');
                    if !hidden && regex.is_match(&name) {
                        self.walk(&path, rest);
                    }
                }
            }
            Part::AnyDepth => self.deep(at, rest, DEEPEST),
        }
    }

    /// `**`: the folder itself and everything below it, never through a link or junction.
    fn deep(&mut self, at: &Path, rest: &[Part], left: usize) {
        self.walk(at, rest);
        if left == 0 {
            return;
        }
        for (name, path, kind) in self.children(at) {
            if kind.is_dir() && !kind.is_symlink() && !name.starts_with('.') && !HEAVY.contains(&name.as_str()) {
                self.deep(&path, rest, left - 1);
            }
        }
    }

    fn add(&mut self, path: &Path) {
        // Links to projects count: many people collect them in one folder.
        let Ok(facts) = path.metadata() else { return };
        let workspace = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("code-workspace"));
        let Some(text) = path.to_str().filter(|_| facts.is_dir() || (self.workspaces && workspace)) else { return };
        if self.seen.insert(places::key(text)) {
            self.scan.projects.push(Project { name: places::name(path), path: text.to_owned() });
        }
    }
}

fn scan(paths: &str, workspaces: bool) -> Scan {
    let mut scanner = Scanner {
        workspaces,
        seen: HashSet::new(),
        entries: 0,
        deadline: Instant::now() + LONGEST_SCAN,
        scan: Scan::default(),
    };
    for raw in paths.split(',').map(str::trim).filter(|raw| !raw.is_empty()).take(100) {
        let (start, parts) = plan(raw);
        // A relative path would depend on where Tezbar was started.
        if start.is_absolute() && start.is_dir() {
            scanner.walk(&start, &parts);
        } else {
            scanner.scan.missing.push(raw.to_owned());
        }
    }
    scanner.scan
}

type Cached = (String, Arc<Scan>);
static LAST: Mutex<Option<Cached>> = Mutex::new(None);

/// The last scan is kept while the person types; opening the command and Refresh scan again.
async fn projects(preferences: &Value, fresh: bool) -> Result<Arc<Scan>, String> {
    let paths = ui::text(preferences, "paths").to_owned();
    let workspaces = preferences["includeWorkspaces"] == true;
    let key = format!("{workspaces}{paths}");
    if !fresh {
        let last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, scan)) = last.as_ref().filter(|(known, _)| *known == key) {
            return Ok(scan.clone());
        }
    }
    let found = tokio::task::spawn_blocking(move || Arc::new(scan(&paths, workspaces))).await.map_err(|e| e.to_string())?;
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, found.clone()));
    Ok(found)
}

/// Recent use counts more than old use.
fn weight(age: i64) -> f64 {
    match age {
        a if a < DAY / 4 => 100.0,
        a if a < DAY => 80.0,
        a if a < 3 * DAY => 60.0,
        a if a < 7 * DAY => 40.0,
        a if a < 14 * DAY => 20.0,
        a if a < 90 * DAY => 10.0,
        _ => 1.0,
    }
}

/// How strongly past choices speak for a project. Choices made after typing the same letters
/// count ten times as much.
fn frecency(entry: &Value, query: &str, now: i64) -> f64 {
    let value = |use_: &Value| {
        let count = use_["count"].as_f64().unwrap_or(0.0).clamp(0.0, 1e6);
        count * weight(now.saturating_sub(use_["last"].as_i64().unwrap_or(0)))
    };
    let same: f64 = entry["queries"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(typed, _)| !query.is_empty() && typed.starts_with(query))
        .map(|(_, use_)| value(use_))
        .sum();
    same * 10.0 + value(entry)
}

fn typed(query: &str) -> String {
    ui::clean_line(query, 80).to_lowercase()
}

fn remember(store: &mut Value, path: &str, query: &str, now: i64) {
    fn bump(entry: &mut Value, now: i64) {
        entry["count"] = json!(entry["count"].as_u64().unwrap_or(0).saturating_add(1));
        entry["last"] = json!(now);
    }
    /// Drops the entries that were used longest ago.
    fn trim(map: &mut Value, most: usize) {
        let Some(map) = map.as_object_mut() else { return };
        while map.len() > most {
            let oldest = map.iter().min_by_key(|(_, use_)| use_["last"].as_i64().unwrap_or(0)).map(|(key, _)| key.clone());
            let Some(oldest) = oldest else { return };
            map.remove(&oldest);
        }
    }
    if !store["projects"].is_object() {
        store["projects"] = json!({});
    }
    let entry = &mut store["projects"][places::key(path)];
    if !entry.is_object() {
        *entry = json!({"queries": {}});
    }
    bump(entry, now);
    let query = typed(query);
    if !query.is_empty() {
        if !entry["queries"].is_object() {
            entry["queries"] = json!({});
        }
        let used = &mut entry["queries"][query];
        if !used.is_object() {
            *used = json!({});
        }
        bump(used, now);
        trim(&mut entry["queries"], 20);
    }
    trim(&mut store["projects"], REMEMBERED);
}

/// The matching projects, best first.
fn ranked<'a>(projects: &'a [Project], store: &Value, query: &str, now: i64) -> Vec<&'a Project> {
    let words = typed(query);
    let mut found: Vec<((f64, i64), i64, &Project)> = projects
        .iter()
        .filter_map(|project| {
            let score = if words.is_empty() {
                0
            } else {
                // A match in the name beats any match in the path.
                search::fuzzy(&words, &project.name)
                    .map(|score| score + 1000)
                    .or_else(|| search::fuzzy(&words, &places::display(&project.path)))?
            };
            let used = store["projects"].get(places::key(&project.path));
            let used = used.map_or((0.0, 0), |entry| (frecency(entry, &words, now), entry["last"].as_i64().unwrap_or(0)));
            Some((used, score, project))
        })
        .collect();
    found.sort_by(|a, b| {
        b.0 .0.total_cmp(&a.0 .0).then(b.0 .1.cmp(&a.0 .1)).then(b.1.cmp(&a.1)).then_with(|| {
            let key = |p: &Project| (p.name.to_lowercase(), p.path.clone());
            key(a.2).cmp(&key(b.2))
        })
    });
    found.into_iter().map(|(_, _, project)| project).collect()
}

fn no_projects(view: &mut View, paths: &str, refresh: String) -> Value {
    let settings = view.action("Open Settings", "settings", Value::Null);
    let (title, hint) = if paths.trim().is_empty() {
        ("Choose your project folders", "Set \"Paths to index\" in the settings, for example ~/work,~/projects".to_owned())
    } else {
        ("No projects found", format!("Looked in {}. Check \"Paths to index\" in the settings.", ui::clean_line(paths, 300)))
    };
    ui::empty("List.EmptyView", title, &hint, &[settings, refresh])
}

async fn show(ctx: &ExtensionContext, preferences: &Value, state: &mut Value, fresh: bool) -> CoreResult {
    let query = ui::text(state, "query").to_owned();
    let mut view = View::default();
    if let Some(path) = state["picker"].as_str() {
        let root = kit::app_picker(ctx, &mut view, path, &query).await;
        return Ok(kit::settled(view.finish(state, "Open With", root)));
    }
    let found = projects(preferences, fresh).await?;
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let best: Vec<Project> = ranked(&found.projects, &store, &query, chrono::Utc::now().timestamp_millis())
        .into_iter()
        .take(kit::PAGE)
        .cloned()
        .collect();
    let folders: Vec<PathBuf> = best.iter().map(|project| PathBuf::from(&project.path)).collect();
    let remotes = tokio::task::spawn_blocking(move || folders.iter().map(|f| git::remotes(f)).collect::<Vec<_>>())
        .await
        .map_err(|e| e.to_string())?;
    let apps: Vec<(&str, App)> = ["editorApp", "editorAppAlt", "terminalApp"]
        .into_iter()
        .filter_map(|key| App::chosen(preferences, key).map(|app| (key, app)))
        .collect();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = Vec::new();
    for (project, remotes) in best.iter().zip(remotes) {
        let mut actions = Vec::new();
        for (key, app) in &apps {
            actions.push(view.action(&format!("Open in {}", app.name), "open", json!({"path": project.path, "in": [key]})));
        }
        if let (Some((_, editor)), Some((_, terminal))) = (apps.iter().find(|a| a.0 == "editorApp"), apps.iter().find(|a| a.0 == "terminalApp")) {
            let both = json!({"path": project.path, "in": ["terminalApp", "editorApp"]});
            actions.push(view.action(&format!("Open in {} and {}", editor.name, terminal.name), "open", both));
        }
        for remote in remotes {
            let title = ui::clean_line(&format!("Open on {} ({})", git::host_name(&remote.host), remote.name), 120);
            actions.push(view.action(&title, "page", json!({"path": project.path, "url": remote.url})));
        }
        actions.push(view.action("Open With…", "with", project.path.as_str()));
        actions.push(view.action(if cfg!(windows) { "Show in File Explorer" } else { "Show in Finder" }, "reveal", project.path.as_str()));
        actions.push(view.action("Copy Path", "copy", project.path.as_str()));
        actions.push(refresh.clone());
        let mut row = ui::list_item(&project.path, &project.name, "", Some(&places::display(&project.path)), actions);
        row["props"]["icon"] = json!(if project.name.ends_with(".code-workspace") { "Document" } else { "Folder" });
        rows.push(row);
    }
    if found.projects.is_empty() {
        rows.push(no_projects(&mut view, ui::text(preferences, "paths"), refresh.clone()));
    } else if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No matching projects", "Try fewer letters.", std::slice::from_ref(&refresh)));
    }
    let count = found.projects.len();
    let placeholder = if count > kit::PAGE { format!("Search {count} projects…") } else { "Search projects…".into() };
    let reply = kit::settled(view.finish(state, "Quick Open Project", kit::list(&placeholder, rows, &[refresh])));
    if !fresh || count == 0 {
        return Ok(reply);
    }
    Ok(if !found.missing.is_empty() {
        kit::with_notice(reply, "Some folders were not found", &ui::clean_line(&found.missing.join(", "), 300), false)
    } else if found.cut {
        kit::with_notice(reply, "Not everything was searched", "The paths cover too many files. Choose narrower ones in the settings.", false)
    } else {
        reply
    })
}

/// Learns from the choice. The action itself already worked, so a problem here stays silent.
async fn used(ctx: &ExtensionContext, state: &Value, path: &str) {
    let query = ui::text(state, "projectQuery").to_owned();
    let path = path.to_owned();
    let _ = sdk::update_store(ctx, STORE, move |store| {
        remember(store, &path, &query, chrono::Utc::now().timestamp_millis());
        Ok(())
    })
    .await;
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let preferences = &payload["preferences"];
    let mut fresh = false;
    match op {
        "extension:run-command" => {
            fresh = true;
            let query = ui::text(payload, "searchText");
            *state = json!({"query": query, "projectQuery": query});
        }
        "extension:search-text-changed" => {
            state["query"] = json!(ui::text(payload, "searchText"));
            if state["picker"].is_null() {
                state["projectQuery"] = state["query"].clone();
            }
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let path = data.as_str().unwrap_or_else(|| ui::text(&data, "path"));
            match verb.as_str() {
                "open" => {
                    for key in data["in"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                        let app = App::chosen(preferences, key).ok_or("Choose the application in the extension settings")?;
                        if key == "terminalApp" && Path::new(path).is_dir() {
                            launch::open_terminal(ctx, &app, path).await?;
                        } else {
                            launch::open_in(ctx, &app, path).await?;
                        }
                    }
                    used(ctx, state, path).await;
                    kit::hide(ctx).await;
                    return Ok(ui::hud(&format!("Opened {}", places::name(Path::new(path)))));
                }
                "with-app" => {
                    launch::open_with(ctx, path, ui::text(&data, "app")).await?;
                    used(ctx, state, path).await;
                    kit::hide(ctx).await;
                    return Ok(ui::hud(&format!("Opened {}", places::name(Path::new(path)))));
                }
                "page" => {
                    let reply = ui::open_url(ctx, ui::text(&data, "url")).await?;
                    used(ctx, state, path).await;
                    return Ok(reply);
                }
                "reveal" => {
                    let reply = kit::reveal(ctx, path).await?;
                    used(ctx, state, path).await;
                    return Ok(reply);
                }
                "copy" => {
                    let reply = ui::copy_text(ctx, path, "Path copied").await?;
                    used(ctx, state, path).await;
                    return Ok(reply);
                }
                "settings" => return kit::open_settings(ctx).await,
                "with" => {
                    state["picker"] = json!(path);
                    state["query"] = json!("");
                }
                "back" => {
                    state["picker"] = Value::Null;
                    state["query"] = json!("");
                    state["projectQuery"] = json!("");
                }
                _ => fresh = verb == "refresh",
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    show(ctx, preferences, state, fresh).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(folders: &[&str]) -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        for folder in folders {
            std::fs::create_dir_all(temp.path().join(folder)).unwrap();
        }
        temp
    }

    fn names(scan: &Scan) -> Vec<&str> {
        scan.projects.iter().map(|p| p.name.as_str()).collect()
    }

    #[test]
    fn plain_paths_list_their_folders() {
        let temp = tree(&["Код; один/проект №1", "Код; один/b", "Код; один/.hidden", "[old]/kept"]);
        std::fs::write(temp.path().join("Код; один/w.code-workspace"), "{}").unwrap();
        std::fs::write(temp.path().join("Код; один/readme.md"), "").unwrap();
        let base = temp.path().join("Код; один");
        let old = temp.path().join("[old]");
        let paths = format!("{0}, {0}/ ,{1},{2}", base.display(), old.display(), temp.path().join("none").display());
        let found = scan(&paths, false);
        assert_eq!(names(&found), ["b", "проект №1", "kept"]);
        assert_eq!(found.missing.len(), 1);
        assert_eq!(names(&scan(&paths, true)).len(), 4);
        assert_eq!(scan(" , relative", false).missing, ["relative"]);
    }

    #[test]
    fn wildcards_follow_the_folder_structure() {
        let temp = tree(&["org-a/one", "org-b/two", "other/three", "deep/x/y/repo", "deep/node_modules/skip/z"]);
        let at = |tail: &str| scan(&format!("{}/{tail}", temp.path().display()), false);
        assert_eq!(names(&at("org-*")), ["one", "two"]);
        assert_eq!(names(&at("org-[!a]")), ["two"]);
        assert_eq!(names(&at("deep/**")), ["node_modules", "x", "y", "repo"]);
        assert_eq!(names(&at("org-[")), Vec::<&str>::new());
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_to_its_own_parent_ends() {
        let temp = tree(&["root/a/b"]);
        let root = temp.path().join("root");
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(root.join("a").join("loop")).arg(&root).output().unwrap();
        assert!(made.status.success());
        let found = scan(&format!("{}/**", root.display()), false);
        assert_eq!(names(&found), ["a", "b", "loop"]);
        assert!(!found.cut);
    }

    #[test]
    fn the_scan_stops_at_its_limit() {
        let temp = tree(&["a", "b"]);
        let mut scanner = Scanner { workspaces: false, seen: HashSet::new(), entries: MOST_ENTRIES - 1, deadline: Instant::now() + LONGEST_SCAN, scan: Scan::default() };
        let (start, parts) = plan(temp.path().to_str().unwrap());
        scanner.walk(&start, &parts);
        assert!(scanner.scan.cut);
    }

    fn project(name: &str) -> Project {
        Project { name: name.into(), path: format!("/code/{name}") }
    }

    #[test]
    fn used_projects_come_first_and_searching_filters() {
        let list = ["alpha", "beta", "gamma-api"].map(project);
        let order = |store: &Value, query: &str| ranked(&list, store, query, 1000).iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        assert_eq!(order(&Value::Null, ""), ["alpha", "beta", "gamma-api"]);
        let mut store = json!({});
        remember(&mut store, "/code/gamma-api", "", 1000);
        assert_eq!(order(&store, ""), ["gamma-api", "alpha", "beta"]);
        assert_eq!(order(&store, "bta"), ["beta"]);
        for _ in 0..3 {
            remember(&mut store, "/code/gamma-api", "", 1000);
        }
        remember(&mut store, "/code/alpha", "a", 1000);
        assert_eq!(order(&store, "a")[0], "alpha");
        assert_eq!(order(&store, "")[0], "gamma-api");
    }

    #[test]
    fn old_use_fades() {
        let entry = json!({"count": 5, "last": 0});
        assert!(frecency(&entry, "", 10) > frecency(&entry, "", 30 * DAY));
        assert_eq!(frecency(&json!({"count": "x", "queries": 3}), "a", 0), 0.0);
    }

    #[test]
    fn the_memory_is_bounded_and_survives_damage() {
        let mut store = json!({"projects": {"/x": 5}});
        remember(&mut store, "/x", "🚀 Привет", 1);
        for n in 0..REMEMBERED + 5 {
            remember(&mut store, &format!("/p{n}"), "", 10 + n as i64);
        }
        let map = store["projects"].as_object().unwrap();
        assert_eq!(map.len(), REMEMBERED);
        assert!(!map.contains_key("/x"));
    }
}
