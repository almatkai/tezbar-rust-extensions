//! Python: search PyPI by name, read a package's page, and start the interpreter.
//!
//! PyPI has no search API. Names come from the public PyPI copy on DoltHub, which needs up to
//! twenty seconds per query, so that lookup runs beside the view: an exact match from PyPI
//! itself is shown first and the list fills in when the slow answer arrives.
use crate::kit::{self, lock};
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use std::{ffi::OsStr, path::PathBuf, sync::Mutex, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const INDEX: &str = "https://www.dolthub.com/api/v1alpha1/iloveitaly/pypi/main";
const LIMIT: usize = 50;
/// Package pages embed the readme and every released file.
const PAGE_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
struct Package {
    name: String,
    summary: String,
    version: String,
}

impl Package {
    fn read(row: &Value) -> Option<Self> {
        let name = ui::text(row, "name");
        valid_name(name).then(|| Self {
            name: name.into(),
            summary: ui::clean_line(ui::text(row, "summary"), 300),
            version: ui::clean_line(ui::text(row, "version"), 60),
        })
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 200 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// Package names hold only these characters, so nothing else can reach the query.
fn name_prefix(typed: &str) -> String {
    let words: Vec<String> = typed
        .split_whitespace()
        .map(|word| word.chars().filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c)).collect())
        .filter(|word: &String| word.contains(|c: char| c.is_ascii_alphanumeric()))
        .collect();
    words.join("-").trim_start_matches(['-', '_', '.']).chars().take(80).collect()
}

fn index_url(prefix: &str) -> String {
    let query = format!("SELECT name, summary, version FROM `projects` WHERE name LIKE '{prefix}%' LIMIT {LIMIT}");
    format!("{INDEX}?q={}", sdk::encode_component(&query))
}

fn read_index(reply: &Value) -> Result<Vec<Package>, String> {
    if reply["query_execution_status"] != "Success" {
        return Err("The package index could not finish the search. Try a longer name.".into());
    }
    let mut packages: Vec<Package> = Vec::new();
    for package in kit::list(&reply["rows"]).iter().filter_map(Package::read) {
        if !packages.iter().any(|p| p.name == package.name) {
            packages.push(package);
        }
    }
    packages.sort_by_key(|p| (p.name.len(), p.name.to_lowercase()));
    Ok(packages)
}

// ---------------------------------------------------------------- The slow lookup

type Answer = Result<Vec<Package>, String>;

/// Recent lookups by prefix; `None` while one runs.
static LOOKUPS: Mutex<Vec<(String, Option<Answer>)>> = Mutex::new(Vec::new());

enum Progress {
    Idle,
    Running,
    Done(Answer),
}

fn progress(prefix: &str) -> Progress {
    match lock(&LOOKUPS).iter().find(|(key, _)| key == prefix) {
        None => Progress::Idle,
        Some((_, None)) => Progress::Running,
        Some((_, Some(answer))) => Progress::Done(answer.clone()),
    }
}

fn record(prefix: &str, answer: Option<Answer>) {
    let mut lookups = lock(&LOOKUPS);
    lookups.retain(|(key, _)| key != prefix);
    lookups.push((prefix.into(), answer));
    if lookups.len() > 40 {
        lookups.remove(0);
    }
}

/// Takes a lookup off the list if its task was stopped before it had an answer.
struct Running(String);

impl Drop for Running {
    fn drop(&mut self) {
        lock(&LOOKUPS).retain(|(key, answer)| *key != self.0 || answer.is_some());
    }
}

fn start_lookup(ctx: &ExtensionContext, prefix: &str) -> Result<(), String> {
    if matches!(progress(prefix), Progress::Running | Progress::Done(Ok(_))) {
        return Ok(());
    }
    record(prefix, None);
    let running = Running(prefix.into());
    let (session, prefix) = (ctx.clone(), prefix.to_owned());
    ctx.spawn(async move {
        let _running = running;
        let reply = web::Request::get(index_url(&prefix)).timeout(45).json().await;
        record(&prefix, Some(reply.and_then(|r| read_index(&r))));
        // The view also polls while it waits, so a missed notice only delays it.
        let _ = session.invalidate();
    })
}

async fn wait_for(prefix: &str, limit: Duration) {
    let _ = tokio::time::timeout(limit, async {
        while matches!(progress(prefix), Progress::Running) {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await;
}

async fn package_page(name: &str) -> Result<Value, String> {
    let url = format!("https://pypi.org/pypi/{}/json", sdk::encode_component(name));
    let reply = web::Request::get(url).limit(PAGE_LIMIT).timeout(20).follow().send().await?;
    if reply.status == 404 {
        return Err(format!("PyPI has no package called {name}"));
    }
    let page = reply.success()?.json()?;
    if page["info"]["name"].is_string() { Ok(page) } else { Err("PyPI returned an unexpected answer".into()) }
}

// ---------------------------------------------------------------- Screens

fn install_command(name: &str) -> String {
    format!("pip install {name}")
}

fn project_url(name: &str) -> String {
    format!("https://pypi.org/project/{name}/")
}

fn row(view: &mut ui::View, package: &Package) -> Value {
    let name = package.name.as_str();
    let actions = vec![
        view.action("View Details", "detail", name),
        view.action("Open on PyPI", "open", project_url(name)),
        view.action("Copy Install Command", "copy", install_command(name)),
        view.action("Copy Package Name", "copy", name),
    ];
    let version = (!package.version.is_empty()).then(|| format!("v{}", package.version));
    let mut item = ui::list_item(name, name, &package.summary, version.as_deref(), actions);
    item["props"]["icon"] = json!("raycast-Box");
    item
}

fn results(state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let prefix = name_prefix(&query);
    let exact = Package::read(&state["exact"]);
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut children = vec![];
    let mut loading = false;
    if query.is_empty() {
        children.push(ui::empty(
            "List.EmptyView",
            "Search PyPI",
            "Type the start of a package name, such as fastapi",
            &[],
        ));
    } else {
        let (mut packages, failure) = match progress(&prefix) {
            _ if prefix.is_empty() => {
                (vec![], Some("Package names use Latin letters, digits, dots and dashes.".to_owned()))
            }
            Progress::Running => {
                loading = true;
                (vec![], None)
            }
            Progress::Done(Ok(found)) => (found, None),
            Progress::Done(Err(reason)) => (vec![], Some(reason)),
            Progress::Idle => (vec![], Some("The search was interrupted.".into())),
        };
        if let Some(exact) = exact {
            packages.retain(|p| !p.name.eq_ignore_ascii_case(&exact.name));
            packages.insert(0, exact);
        }
        let title = match (&failure, loading) {
            (_, true) => "Looking up more names\u{2026}".to_owned(),
            (Some(reason), _) => format!("Name search failed: {reason}"),
            _ => format!("{} packages", packages.len()),
        };
        if !packages.is_empty() {
            let rows = packages.iter().take(LIMIT + 1).map(|p| row(&mut view, p)).collect();
            children.push(ui::section(&title, rows));
        }
        let web_search = format!("https://pypi.org/search/?q={}", sdk::encode_form_query(&query));
        let open = view.action("Search on pypi.org", "open", web_search);
        let subtitle = if packages.is_empty() {
            match (&failure, loading) {
                (_, true) => "Looking up names. This can take up to 20 seconds.",
                (Some(reason), _) => reason.as_str(),
                _ => "No package name starts with this",
            }
        } else {
            ""
        };
        let heading = format!("Search pypi.org for \u{201c}{query}\u{201d}");
        let mut item = ui::list_item("web-search", &heading, subtitle, None, vec![open]);
        item["props"]["icon"] = json!("raycast-MagnifyingGlass");
        children.push(ui::section("On the web", vec![item]));
    }
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Search packages by name",
            "searchText": query,
            "filtering": false,
            "__hasServerSearch": true,
            "isLoading": loading,
            "actionIds": [refresh],
        }),
        children,
    );
    let mut reply = kit::finish(view, state, "Search PyPI", root);
    if loading {
        reply["refreshMs"] = json!(1000);
    }
    state["waiting"] = json!(loading);
    reply
}

async fn search(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    state["screen"] = json!("list");
    state["exact"] = Value::Null;
    let prefix = name_prefix(ui::text(state, "query"));
    if !prefix.is_empty() {
        start_lookup(ctx, &prefix)?;
        let exact = async {
            let page = tokio::time::timeout(Duration::from_secs(6), package_page(&prefix)).await;
            page.ok().and_then(Result::ok)
        };
        let (page, ()) = tokio::join!(exact, wait_for(&prefix, Duration::from_millis(1500)));
        if let Some(page) = page {
            let info = &page["info"];
            state["exact"] = json!({"name": info["name"], "summary": info["summary"], "version": info["version"]});
        }
    }
    Ok(results(state))
}

fn description(info: &Value) -> String {
    let text = ui::bounded(ui::text(info, "description"), 200_000);
    if text.trim().is_empty() || text.trim() == "UNKNOWN" {
        return "The author has not written a description.".into();
    }
    // The page is a document in the format it declares. Only Markdown can be rendered.
    if ui::text(info, "description_content_type").starts_with("text/markdown") {
        text
    } else {
        format!("~~~~text\n{}\n~~~~", text.replace("~~~~", "~ ~ ~ ~"))
    }
}

fn metadata(page: &Value) -> Value {
    let info = &page["info"];
    let kind = "Detail";
    let released = kit::list(&page["urls"])
        .iter()
        .filter_map(|file| DateTime::parse_from_rfc3339(ui::text(file, "upload_time_iso_8601")).ok())
        .min()
        .map_or_else(|| "Unknown".into(), |t| t.with_timezone(&Local).format("%b %-d, %Y").to_string());
    let mut rows = vec![
        kit::label(kind, "Name", ui::text(info, "name")),
        kit::label(kind, "Latest version", ui::text(info, "version")),
        kit::label(kind, "Released", &released),
    ];
    let python = ui::text(info, "requires_python");
    if !python.is_empty() {
        rows.push(kit::label(kind, "Requires Python", python));
    }
    let summary = ui::clean_line(ui::text(info, "summary"), 600);
    if !summary.is_empty() {
        rows.push(kit::label(kind, "Summary", &summary));
    }
    let keywords = ui::clean_line(ui::text(info, "keywords"), 1000);
    let split: Vec<&str> = if keywords.contains(',') {
        keywords.split(',').map(str::trim).filter(|k| !k.is_empty()).take(30).collect()
    } else {
        keywords.split_whitespace().take(30).collect()
    };
    if !split.is_empty() {
        rows.push(kit::tags(kind, "Keywords", split.into_iter().map(|k| (k, None))));
    }
    if let Some(links) = info["project_urls"].as_object().filter(|l| !l.is_empty()) {
        rows.push(kit::separator(kind));
        for (name, target) in links.iter().take(20) {
            let target = target.as_str().unwrap_or_default();
            rows.push(kit::link(kind, name, web::safe_link(target).as_deref().unwrap_or(target), target));
        }
    }
    ui::node("Detail.Metadata", json!({}), rows)
}

async fn detail(state: &mut Value, name: &str) -> Value {
    state["screen"] = json!("detail");
    state["package"] = json!(name);
    let page = package_page(name).await;
    let mut view = ui::View::default();
    let back = view.callback("back", Value::Null);
    let mut root = match page {
        Ok(page) => {
            let info = &page["info"];
            let (name, version) = (ui::text(info, "name"), ui::text(info, "version"));
            let mut actions = vec![
                view.action("Copy Install Command", "copy", install_command(name)),
                view.action("Copy Package Name", "copy", name),
                view.action("Copy Name With Version", "copy", format!("{name}=={version}")),
                view.action("Open on PyPI", "open", project_url(name)),
            ];
            actions.push(view.action("Refresh", "refresh", Value::Null));
            let mut root =
                ui::node("Detail", json!({"markdown": description(info), "actionIds": actions}), vec![]);
            root["metadata"] = metadata(&page);
            root
        }
        Err(reason) => {
            let actions = vec![
                view.action("Refresh", "refresh", Value::Null),
                view.action("Open on PyPI", "open", project_url(name)),
            ];
            kit::trouble("Could not load this package", &reason, actions)
        }
    };
    root["props"]["backActionId"] = json!(back);
    kit::finish(view, state, name, root)
}

// ---------------------------------------------------------------- The interpreter

fn find(folders: &OsStr, names: &[&str]) -> Vec<PathBuf> {
    std::env::split_paths(folders)
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| names.iter().map(move |name| folder.join(name)))
        // Store aliases such as wt.exe are links that `exists` cannot follow.
        .filter(|path| path.symlink_metadata().is_ok_and(|m| !m.is_dir()))
        .collect()
}

/// Windows puts an empty `python.exe` on the path that only advertises the Store.
#[cfg(windows)]
async fn works(path: &std::path::Path) -> bool {
    if path.symlink_metadata().map_or(true, |m| m.len() > 0) {
        return true;
    }
    let mut command = tokio::process::Command::new(path);
    command
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .kill_on_drop(true);
    let status = tokio::time::timeout(Duration::from_secs(5), command.status()).await;
    matches!(status, Ok(Ok(status)) if status.success())
}

/// The app starts the terminal, not this process: Windows ends everything an extension
/// started when the extension itself is unloaded.
#[cfg(windows)]
async fn interpreter(ctx: &ExtensionContext) -> CoreResult {
    let folders = std::env::var_os("PATH").unwrap_or_default();
    let mut python = None;
    for name in ["python.exe", "python3.exe", "py.exe", "python.bat"] {
        for path in find(&folders, &[name]) {
            if works(&path).await {
                python = Some(path);
                break;
            }
        }
        if python.is_some() {
            break;
        }
    }
    let python = python.ok_or("Python was not found. Install it from python.org and add it to PATH.")?;
    let target = python.to_str().ok_or("The path to Python cannot be used")?;
    // A semicolon separates commands for Windows Terminal, and it cannot start batch files.
    if !target.contains(';') && target.ends_with(".exe") {
        if let Some(terminal) = find(&folders, &["wt.exe"]).first() {
            let request = json!({"path": target, "appPath": terminal});
            let opened = ctx.host("host.shell.openWithApp", request).await;
            if opened.and_then(|r| ui::checked(r, "refused")).is_ok() {
                return Ok(sdk::no_view("Python opened in Windows Terminal"));
            }
        }
    }
    ui::checked(sdk::open(ctx, target).await?, "Windows could not start Python")?;
    Ok(sdk::no_view("Python opened in a new window"))
}

#[cfg(not(windows))]
async fn interpreter(ctx: &ExtensionContext) -> CoreResult {
    let mut folders = std::env::var_os("PATH").unwrap_or_default();
    // An app started from the Dock gets a short PATH without Homebrew.
    folders.push(":/opt/homebrew/bin:/usr/local/bin:/usr/bin");
    let python = find(&folders, &["python3"])
        .into_iter()
        .next()
        .ok_or("Python was not found. Install it from python.org or with Homebrew.")?;
    let request = json!({"path": python, "appPath": "/System/Applications/Utilities/Terminal.app"});
    ui::checked(ctx.host("host.shell.openWithApp", request).await?, "Terminal could not be opened")?;
    Ok(sdk::no_view("Python opened in Terminal"))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if command == "python-interpretor" {
        return if op == kit::RUN { interpreter(ctx).await } else { Ok(sdk::unchanged()) };
    }
    match op {
        kit::RUN => {
            state["query"] = json!(kit::typed(payload));
            search(ctx, state).await
        }
        kit::SEARCH => {
            state["query"] = json!(kit::typed(payload));
            tokio::time::sleep(kit::TYPING_PAUSE).await;
            search(ctx, state).await
        }
        "extension:refresh-session" => {
            let prefix = name_prefix(ui::text(state, "query"));
            let ready = state["screen"] == "list" && state["waiting"] == true;
            if ready && !matches!(progress(&prefix), Progress::Running) {
                Ok(results(state))
            } else {
                Ok(sdk::unchanged())
            }
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "detail" => Ok(detail(state, data.as_str().unwrap_or_default()).await),
                "refresh" if state["screen"] == "detail" => {
                    let name = ui::text(state, "package").to_owned();
                    Ok(detail(state, &name).await)
                }
                "refresh" => {
                    let prefix = name_prefix(ui::text(state, "query"));
                    lock(&LOOKUPS).retain(|(key, answer)| *key != prefix || answer.is_none());
                    search(ctx, state).await
                }
                _ => {
                    state["screen"] = json!("list");
                    Ok(results(state))
                }
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_but_name_characters_reaches_the_query() {
        assert_eq!(name_prefix("fast api"), "fast-api");
        assert_eq!(name_prefix("x' OR 1=1; -- %"), "x-OR-11");
        assert_eq!(name_prefix("питон \u{1F40D}"), "");
        assert_eq!(name_prefix("--typing_ext"), "typing_ext");
        assert_eq!(name_prefix(&"a".repeat(5000)).len(), 80);
        assert!(index_url("numpy").ends_with("LIKE%20'numpy%25'%20LIMIT%2050"));
    }

    #[test]
    fn index_rows_are_checked_and_sorted() {
        let rows = json!({"query_execution_status": "Success", "rows": [
            {"name": "fastapi-users", "summary": "Users", "version": "1"},
            {"name": "fastapi", "summary": "API\nframework", "version": "2"},
            {"name": "fastapi", "summary": "again", "version": "2"},
            {"name": "bad/../name"}, {"name": null}, 7
        ]});
        let found = read_index(&rows).unwrap();
        let names: Vec<_> = found.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["fastapi", "fastapi-users"]);
        assert_eq!(found[0].summary, "API framework");
        assert!(read_index(&json!({"query_execution_status": "Error"})).is_err());
    }

    #[test]
    fn descriptions_respect_their_format() {
        let markdown = json!({"description": "# Hi", "description_content_type": "text/markdown; charset=UTF-8"});
        assert_eq!(description(&markdown), "# Hi");
        let rst = json!({"description": "Title\n=====\n~~~~\nx", "description_content_type": null});
        assert!(description(&rst).starts_with("~~~~text\nTitle"));
        assert_eq!(description(&rst).matches("~~~~").count(), 2);
        assert!(description(&json!({"description": "UNKNOWN"})).contains("not written"));
    }

    #[test]
    fn metadata_survives_missing_fields() {
        metadata(&json!({}));
        let page = json!({"info": {"name": "a", "keywords": "web, api,,", "project_urls": {"Home": "javascript:1"}},
            "urls": [{"upload_time_iso_8601": "2025-03-23T22:55:42.101023Z"}]});
        let text = metadata(&page).to_string();
        assert!(text.contains("2025") && text.contains("\"web\"") && !text.contains("\"target\""), "{text}");
    }

    #[test]
    fn a_stopped_lookup_can_start_again() {
        record("test-stopped", None);
        assert!(matches!(progress("test-stopped"), Progress::Running));
        drop(Running("test-stopped".into()));
        assert!(matches!(progress("test-stopped"), Progress::Idle));
        record("test-done", Some(Ok(vec![])));
        drop(Running("test-done".into()));
        assert!(matches!(progress("test-done"), Progress::Done(Ok(_))));
    }

    #[test]
    fn programs_are_found_only_in_absolute_folders() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("python.exe"), "x").unwrap();
        std::fs::create_dir(folder.path().join("wt.exe")).unwrap();
        let paths = std::env::join_paths([PathBuf::from("relative"), folder.path().into()]).unwrap();
        assert_eq!(find(&paths, &["python.exe"]), [folder.path().join("python.exe")]);
        assert!(find(&paths, &["wt.exe"]).is_empty());
    }
}
