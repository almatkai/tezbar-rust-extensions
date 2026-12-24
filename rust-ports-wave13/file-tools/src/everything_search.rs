//! Everything: instant file search through voidtools' `es.exe`, a folder browser, and search
//! on Everything ETP servers. Windows only, like Everything itself.
mod etp;

use crate::shared;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::time::{sleep, timeout};

const INSTALL: &str = "winget install --id=voidtools.Everything.Cli -e";
const DOWNLOADS: &str = "https://www.voidtools.com/downloads/";
const MAX_ROWS: usize = 300;

enum Failure {
    NotRunning,
    Message(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

fn find_es(preferences: &Value) -> Option<PathBuf> {
    let chosen = ui::text(preferences, "esExePath").trim();
    if !chosen.is_empty() {
        let path = shared::expand_home(chosen);
        let path = if path.is_dir() { path.join("es.exe") } else { path };
        return Some(path).filter(|p| p.is_file());
    }
    let programs = ["ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|root| Path::new(&root).join("Everything"))
        .collect::<Vec<_>>();
    shared::find_program("es", None, &[]).or_else(|| programs.into_iter().map(|p| p.join("es.exe")).find(|p| p.is_file()))
}

/// Splits a command typed into a setting. Double quotes group words.
fn split_command(raw: &str) -> Vec<String> {
    let (mut words, mut word, mut quoted, mut started) = (vec![], String::new(), false, false);
    for c in raw.chars() {
        match c {
            '"' => (quoted, started) = (!quoted, true),
            c if c.is_whitespace() && !quoted => {
                if std::mem::take(&mut started) {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// Search text goes to es.exe unparsed, since it reads quotes in its own way. Quoting the first
/// character of a word such as `-export-csv` keeps it a search term instead of an option.
fn search_terms(text: &str) -> String {
    let (mut out, mut quoted, mut start) = (String::new(), false, true);
    for c in text.trim().chars().map(|c| if c.is_control() { ' ' } else { c }) {
        if c == '"' {
            quoted = !quoted;
        }
        if start && !quoted && matches!(c, '-' | '/') {
            out.push_str(&format!("\"{c}\""));
        } else {
            out.push(c);
        }
        start = c == ' ' && !quoted;
    }
    if quoted {
        out.push('"');
    }
    out
}

fn number(preferences: &Value, key: &str, default: usize) -> usize {
    ui::text(preferences, key).trim().parse().unwrap_or(default)
}

/// The file names in an es.exe CSV export.
fn csv_paths(text: &str) -> Vec<String> {
    let mut rows = vec![vec![String::new()]];
    let mut quoted = false;
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        let Some(row) = rows.last_mut() else { break };
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                if let Some(cell) = row.last_mut() {
                    cell.push('"');
                }
            }
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(String::new()),
            '\n' if !quoted => rows.push(vec![String::new()]),
            '\r' if !quoted => {}
            c => {
                if let Some(cell) = row.last_mut() {
                    cell.push(c);
                }
            }
        }
    }
    let header = rows.first().and_then(|row| row.iter().position(|c| c.eq_ignore_ascii_case("filename")));
    rows.into_iter()
        .skip(usize::from(header.is_some()))
        .filter_map(|row| row.into_iter().nth(header.unwrap_or(0)))
        .filter(|path| !path.is_empty())
        .collect()
}

async fn run_es(ctx: &ExtensionContext, es: &Path, preferences: &Value, text: &str) -> Result<Vec<String>, Failure> {
    let temp = ctx.paths.temp_dir.clone();
    let export = shared::blocking(move || {
        std::fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
        let file = tempfile::Builder::new().prefix("everything-").suffix(".csv").tempfile_in(temp);
        Ok(file.map_err(|e| format!("Could not create a temporary file: {e}"))?.into_temp_path())
    })
    .await?;
    let limit = number(preferences, "maxResults", 100).clamp(1, MAX_ROWS);
    for attempt in 0..2 {
        let mut command = shared::command(es);
        // Exporting to a file is the only way to get names outside the console code page.
        command.arg("-export-csv").arg(&export).args(["-n", &limit.to_string(), "-filename-column"]);
        command.args(ui::text(preferences, "defaultSort").split_whitespace());
        command.args(split_command(ui::text(preferences, "customCliArgs")));
        if preferences["useRegex"] == true {
            command.arg("-r");
        }
        command.raw_arg(search_terms(text));
        let output = timeout(Duration::from_secs(10), command.output())
            .await
            .map_err(|_| Failure::Message("Everything took too long to answer".into()))?
            .map_err(|e| Failure::Message(format!("es.exe could not be started: {e}")))?;
        let retry = attempt == 0;
        if output.status.success() {
            return shared::blocking({
                let path = export.to_path_buf();
                move || {
                    let bytes = std::fs::read(path).map_err(|_| "es.exe did not write its results")?;
                    Ok(csv_paths(&String::from_utf8_lossy(&bytes)))
                }
            })
            .await
            .map_err(Failure::Message);
        }
        let message = String::from_utf8_lossy(&output.stderr);
        // es.exe answers 8 when it finds no Everything window. That also happens for a moment
        // while Everything starts, so ask twice.
        if output.status.code() == Some(8) || message.contains("Everything IPC") {
            if retry {
                sleep(Duration::from_millis(150)).await;
                continue;
            }
            return Err(Failure::NotRunning);
        }
        let message = ui::clean_line(&message, 300);
        return Err(Failure::Message(if message.is_empty() {
            format!("es.exe stopped with code {}", output.status.code().unwrap_or(-1))
        } else {
            message
        }));
    }
    Err(Failure::NotRunning)
}

fn stamp(time: std::io::Result<SystemTime>) -> Value {
    time.ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(Value::Null, |d| json!(d.as_secs()))
}

fn entry(path: &Path) -> Value {
    let info = std::fs::metadata(path).ok();
    let name = path.file_name().map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy());
    let mut entry = json!({"path": path.to_string_lossy(), "name": name, "folder": false});
    if let Some(info) = info {
        entry["folder"] = json!(info.is_dir());
        entry["size"] = if info.is_dir() { Value::Null } else { json!(info.len()) };
        entry["modified"] = stamp(info.modified());
        entry["created"] = stamp(info.created());
    }
    entry
}

async fn entries(paths: Vec<String>) -> Vec<Value> {
    let bare = paths.iter().map(|p| json!({"path": p, "name": p, "folder": false})).collect();
    let work = shared::blocking(move || Ok(paths.iter().map(|p| entry(Path::new(p))).collect::<Vec<_>>()));
    // A sleeping network drive must not block the list.
    timeout(Duration::from_secs(4), work).await.ok().and_then(Result::ok).unwrap_or(bare)
}

/// One folder, folders first, filtered by name.
fn browse(folder: &Path, filter: &str) -> Result<(Vec<Value>, usize), String> {
    let filter = filter.trim().to_lowercase();
    let mut found: Vec<(bool, String, PathBuf)> = std::fs::read_dir(folder)
        .map_err(|e| format!("This folder cannot be read: {e}"))?
        .filter_map(Result::ok)
        .map(|item| {
            let name = item.file_name().to_string_lossy().into_owned();
            (!item.path().is_dir(), name.to_lowercase(), item.path())
        })
        .filter(|(_, name, _)| name.contains(&filter))
        .collect();
    found.sort();
    let total = found.len();
    Ok((found.iter().take(MAX_ROWS).map(|(_, _, path)| entry(path)).collect(), total))
}

fn date(seconds: &Value) -> Option<String> {
    let time = chrono::DateTime::from_timestamp(seconds.as_i64()?, 0)?;
    Some(time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
}

fn runs_as_admin(name: &str) -> bool {
    let extension = shared::split_name(name).1.to_ascii_lowercase();
    ["exe", "com", "bat", "cmd", "vbs", "msi"].contains(&extension.as_str())
}

fn row(view: &mut ui::View, index: usize, item: &Value, preferences: &Value, details: bool, browsing: bool) -> Value {
    let (path, name) = (ui::text(item, "path"), ui::text(item, "name"));
    let folder = item["folder"] == true;
    let mut ids = vec![view.action("Open", "open", path), view.action("Show in Explorer", "reveal", path)];
    if preferences["openFolderAsDefault"] == true {
        ids.swap(0, 1);
    }
    if folder {
        ids.push(view.action("Browse Folder", "browse", path));
    } else {
        ids.push(view.action("Copy File", "copy-file", path));
        if runs_as_admin(name) {
            ids.push(view.action("Run as Administrator", "admin", path));
        }
    }
    ids.push(view.action("Copy Name", "copy", name));
    ids.push(view.action("Copy Path", "copy", path));
    if let Some(parent) = Path::new(path).parent() {
        if !browsing {
            ids.push(view.action("Browse Containing Folder", "browse", parent.to_string_lossy().as_ref()));
        } else if let Some(above) = parent.parent() {
            ids.push(view.action("Go to Parent Folder", "browse", above.to_string_lossy().as_ref()));
        }
    }
    ids.push(view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null));
    let place = Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let size = item["size"].as_u64().map(shared::size);
    let accessory = if folder { Some("Folder") } else { size.as_deref() };
    if !details {
        return ui::list_item(&format!("{index}"), name, if browsing { "" } else { &place }, accessory, ids);
    }
    let mut node = ui::list_item(&format!("{index}"), name, "", None, ids);
    let facts = [
        ("Name", Some(name.to_owned())),
        ("Folder", Some(place)),
        ("Type", Some(if folder { "Folder".to_owned() } else { shared::split_name(name).1.to_uppercase() })),
        ("Size", size),
        ("Created", date(&item["created"])),
        ("Modified", date(&item["modified"])),
    ];
    let labels = facts
        .into_iter()
        .filter_map(|(title, text)| {
            let text = text.filter(|t| !t.is_empty())?;
            Some(ui::node("List.Item.Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]))
        })
        .collect();
    let mut detail = ui::node("List.Item.Detail", json!({}), vec![]);
    detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), labels);
    node["children"] = json!([detail]);
    node
}

/// Draws whatever `state` holds: search results or the folder being browsed.
fn render(state: &mut Value, preferences: &Value) -> Value {
    let mut view = ui::View::default();
    let details = state["details"] == true;
    let browsing = state["trail"].as_array().is_some_and(|t| !t.is_empty());
    let rows = state["rows"].as_array().cloned().unwrap_or_default();
    let children = if rows.is_empty() {
        let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
        if state["notRunning"] == true {
            ids.push(view.action("Open Download Page", "link", DOWNLOADS));
        }
        ids.push(view.action("Open Settings", "settings", Value::Null));
        vec![ui::empty("List.EmptyView", ui::text(state, "title"), ui::text(state, "message"), &ids)]
    } else {
        let nodes: Vec<_> =
            rows.iter().enumerate().map(|(i, item)| row(&mut view, i, item, preferences, details, browsing)).collect();
        vec![ui::section(ui::text(state, "title"), nodes)]
    };
    let mut props = json!({
        "searchBarPlaceholder": if browsing { "Filter this folder" } else { "Search files and folders with Everything" },
        "__hasServerSearch": true,
        "filtering": false,
        "isShowingDetail": details && !rows.is_empty(),
    });
    if browsing {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    shared::finish(view, state, "Everything", ui::node("List", props, children))
}

fn missing(state: &mut Value, preferences: &Value) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Copy Install Command", "copy", INSTALL),
        view.action("Open Download Page", "link", DOWNLOADS),
        view.action("Open Settings", "settings", Value::Null),
        view.action("Check Again", "refresh", Value::Null),
    ];
    let reason = if ui::text(preferences, "esExePath").trim().is_empty() {
        "The command line program of Everything, es.exe, was not found."
    } else {
        "The es.exe path in the settings does not lead to a file."
    };
    let markdown = format!(
        "# Everything needs es.exe\n\n{reason}\n\n1. Install Everything from voidtools and keep it running.\n2. Install its command line program:\n\n```\n{INSTALL}\n```\n\n3. Choose Check Again. If es.exe is in an unusual place, set its path in the settings."
    );
    shared::finish(view, state, "Everything", ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]))
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let text = ui::text(state, "text").to_owned();
    state["notRunning"] = json!(false);
    if let Some(folder) = state["trail"].as_array().and_then(|t| t.last()).and_then(Value::as_str).map(PathBuf::from) {
        let shown = folder.to_string_lossy().into_owned();
        let found = shared::blocking(move || browse(&folder, &text)).await;
        (state["rows"], state["title"], state["message"]) = match found {
            Ok((rows, total)) if total > 0 => {
                let more = if total > rows.len() { format!(" (first {} of {total})", rows.len()) } else { String::new() };
                (json!(rows), json!(format!("{shown}{more}")), Value::Null)
            }
            Ok(_) => (json!([]), json!("Nothing here"), json!("The folder is empty or nothing matches the filter.")),
            Err(error) => (json!([]), json!("Cannot open this folder"), json!(error)),
        };
        return Ok(render(state, preferences));
    }
    let Some(es) = find_es(preferences) else {
        return Ok(missing(state, preferences));
    };
    let least = number(preferences, "minCharsToSearch", 3).max(1);
    (state["rows"], state["title"], state["message"]) = if text.trim().chars().count() < least {
        let message = format!("Type at least {}.", shared::plural(least, "character"));
        (json!([]), json!("Search your computer"), json!(message))
    } else {
        // Typing cancels this operation, so the pause drops the searches in between.
        sleep(Duration::from_millis(120)).await;
        match run_es(ctx, &es, preferences, &text).await {
            Ok(paths) if paths.is_empty() => {
                (json!([]), json!("No results"), json!("Everything found no file or folder with that name."))
            }
            Ok(paths) => {
                let rows = entries(paths).await;
                let title = shared::plural(rows.len(), "result");
                (json!(rows), json!(title), Value::Null)
            }
            Err(Failure::NotRunning) => {
                state["notRunning"] = json!(true);
                (json!([]), json!("Everything is not running"), json!("Start Everything, then choose Refresh."))
            }
            Err(Failure::Message(error)) => (json!([]), json!("The search failed"), json!(error)),
        }
    };
    Ok(render(state, preferences))
}

/// Runs the user's own file manager from the `fileExplorerCommand` setting.
fn explorer(raw: &str, folder: &Path) -> Result<(), String> {
    let mut words = split_command(raw).into_iter();
    let name = words.next().ok_or("The custom file explorer command is empty")?;
    let program = Some(PathBuf::from(&name))
        .filter(|p| p.is_absolute() && p.is_file())
        .or_else(|| shared::find_program(name.trim_end_matches(".exe"), None, &[]))
        .ok_or("The program in the custom file explorer command was not found")?;
    let folder = folder.to_string_lossy();
    let mut placed = false;
    let mut arguments: Vec<String> = words
        .map(|word| {
            placed |= word.contains("%s");
            word.replace("%s", &folder)
        })
        .collect();
    if !placed {
        arguments.push(folder.into_owned());
    }
    // The file manager is the user's window, so it has to outlive this extension.
    crate::detached::start(&program, &arguments)
        .map_err(|e| format!("The custom file explorer could not be started: {e}"))
}

async fn run_as_admin(ctx: &ExtensionContext, path: &str) -> CoreResult {
    let name = Path::new(path).file_name().unwrap_or_default().to_string_lossy();
    if !Path::new(path).is_file() {
        return Err("That file no longer exists".into());
    }
    let question = format!("{name} will be able to change the whole system.\n{path}");
    if !shared::confirm(ctx, "Run as administrator?", &question, "Run").await? {
        return Ok(sdk::unchanged());
    }
    let shell = shared::find_program("powershell", None, &[]).ok_or("Windows PowerShell was not found")?;
    // The path travels in a variable, so nothing in it can be read as PowerShell code.
    let status = shared::command(&shell)
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg("$ErrorActionPreference = 'Stop'; Start-Process -FilePath $env:TEZBAR_RUN_TARGET -Verb RunAs")
        .env("TEZBAR_RUN_TARGET", path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let status = timeout(Duration::from_secs(90), status)
        .await
        .map_err(|_| "Windows did not answer the administrator request in time")?
        .map_err(|e| format!("PowerShell could not be started: {e}"))?;
    if !status.success() {
        return Ok(ui::toast("Not started", "Windows did not allow the program to start", false));
    }
    Ok(ui::hud("Started as administrator"))
}

async fn search_everything(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    match op {
        "extension:run-command" => {
            *state = json!({"text": ui::text(payload, "searchText"), "trail": []});
            return show(ctx, payload, state).await;
        }
        "extension:search-text-changed" => {
            state["text"] = payload["searchText"].clone();
            return show(ctx, payload, state).await;
        }
        "extension:refresh-session" => return show(ctx, payload, state).await,
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let Some((verb, data)) = shared::route(state, payload) else {
        return Ok(render(state, preferences));
    };
    let target = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "open" => shared::open_path(ctx, target).await,
        "reveal" => {
            let custom = ui::text(preferences, "fileExplorerCommand");
            if custom.trim().is_empty() {
                return shared::reveal(ctx, target).await;
            }
            let path = Path::new(target);
            let folder = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
            explorer(custom, folder)?;
            Ok(sdk::unchanged())
        }
        "copy" => ui::copy_text(ctx, target, "Copied").await,
        "copy-file" => {
            if !Path::new(target).is_file() {
                return Err("That file no longer exists".into());
            }
            let reply = ctx.host("host.clipboard.writeFiles", json!({"paths": [target]})).await?;
            ui::checked(reply, "Tezbar could not copy the file")?;
            Ok(ui::hud("File copied"))
        }
        "admin" => run_as_admin(ctx, target).await,
        "link" => ui::open_url(ctx, target).await,
        "settings" => shared::settings(ctx).await,
        "details" => {
            state["details"] = json!(state["details"] != true);
            Ok(render(state, preferences))
        }
        "browse" => {
            if state["trail"].as_array().is_none_or(Vec::is_empty) {
                state["query"] = state["text"].take();
            }
            if let Some(trail) = state["trail"].as_array_mut() {
                trail.push(json!(target));
            }
            state["text"] = json!("");
            show(ctx, payload, state).await
        }
        "back" => {
            if let Some(trail) = state["trail"].as_array_mut() {
                trail.pop();
            }
            let searching = state["trail"].as_array().is_none_or(Vec::is_empty);
            state["text"] = if searching { state["query"].take() } else { json!("") };
            show(ctx, payload, state).await
        }
        _ => show(ctx, payload, state).await,
    }
}

async fn fetch(servers: &[etp::Server], state: &mut Value, more: bool) {
    let mask = ui::text(state, "mask").to_owned();
    let offsets: Vec<Option<usize>> = (0..servers.len())
        .map(|i| if more { state["next"][i].as_u64().map(|n| n as usize) } else { Some(0) })
        .collect();
    let mut tasks = tokio::task::JoinSet::new();
    for (index, (server, offset)) in servers.iter().cloned().zip(&offsets).enumerate() {
        if let Some(offset) = *offset {
            let mask = mask.clone();
            tasks.spawn(async move { (index, offset, etp::search(&server, &mask, offset).await) });
        }
    }
    let mut answers = vec![];
    while let Some(Ok(answer)) = tasks.join_next().await {
        answers.push(answer);
    }
    answers.sort_by_key(|answer| answer.0);
    let mut rows = if more { state["rows"].as_array().cloned().unwrap_or_default() } else { vec![] };
    let mut next = vec![Value::Null; servers.len()];
    let mut errors = if more { state["errors"].as_array().cloned().unwrap_or_default() } else { vec![] };
    for (index, offset, answer) in answers {
        match answer {
            Ok(found) => {
                if found.len() == etp::PAGE {
                    next[index] = json!(offset + found.len());
                }
                rows.extend(found.into_iter().map(|mut item| {
                    item["server"] = json!(servers[index].name);
                    item
                }));
            }
            Err(error) => errors.push(json!({"server": servers[index].name, "error": error})),
        }
    }
    if rows.len() >= MAX_ROWS {
        rows.truncate(MAX_ROWS);
        next.fill(Value::Null);
    }
    (state["rows"], state["next"], state["errors"]) = (json!(rows), json!(next), json!(errors));
}

fn server_view(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let settings = view.action("Open Settings", "settings", Value::Null);
    let rows = state["rows"].as_array().cloned().unwrap_or_default();
    let errors = state["errors"].as_array().cloned().unwrap_or_default();
    let mut children = vec![];
    if !errors.is_empty() {
        let nodes = errors.iter().enumerate().map(|(i, e)| {
            let ids = vec![refresh.clone(), settings.clone()];
            ui::list_item(&format!("error-{i}"), ui::text(e, "server"), ui::text(e, "error"), None, ids)
        });
        children.push(ui::section("Not available", nodes.collect()));
    }
    if !rows.is_empty() {
        let nodes = rows.iter().enumerate().map(|(i, item)| {
            let (name, path) = (ui::text(item, "name"), ui::text(item, "path"));
            let separator = if path.contains('/') { '/' } else { '\\' };
            let full = if path.is_empty() { name.to_owned() } else { format!("{}{separator}{name}", path.trim_end_matches(separator)) };
            let kind = if item["folder"] == true { Some("Folder".into()) } else { item["size"].as_u64().map(shared::size) };
            let accessory = kind.into_iter().chain([ui::text(item, "server").to_owned()]).collect::<Vec<_>>().join(", ");
            let ids = vec![
                view.action("Copy Full Path", "copy", full.as_str()),
                view.action("Copy Name", "copy", name),
                refresh.clone(),
            ];
            ui::list_item(&format!("{i}"), name, path, Some(&accessory), ids)
        });
        children.push(ui::section(&shared::plural(rows.len(), "result"), nodes.collect()));
    }
    if children.is_empty() {
        let message = format!("No server has a file that matches {}", ui::text(state, "mask"));
        children.push(ui::empty("List.EmptyView", "No results", &message, &[refresh, settings]));
    }
    let more = state["next"].as_array().is_some_and(|n| n.iter().any(|v| !v.is_null()));
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "File mask, for example *.jpg",
            "searchText": ui::text(state, "mask"),
            "__hasServerSearch": true,
            "filtering": false,
            "__hasMore": more,
        }),
        children,
    );
    shared::finish(view, state, "Everything Servers", root)
}

async fn evy(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut more = false;
    match op {
        "extension:run-command" => {
            let mask = ui::text(&payload["argumentValues"], "mask").trim();
            *state = json!({"mask": if mask.is_empty() { "*.jpg" } else { mask }});
        }
        "extension:search-text-changed" => {
            let mask = ui::text(payload, "searchText").trim();
            if mask == ui::text(state, "mask") {
                return Ok(sdk::unchanged());
            }
            state["mask"] = json!(if mask.is_empty() { "*.jpg" } else { mask });
            sleep(Duration::from_millis(250)).await;
        }
        "extension:load-more" => more = true,
        "extension:refresh-session" => {}
        "extension:invoke-action" => match shared::route(state, payload) {
            Some((verb, data)) if verb == "copy" => {
                return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await
            }
            Some((verb, _)) if verb == "settings" => return shared::settings(ctx).await,
            _ => {}
        },
        _ => return Ok(sdk::unchanged()),
    }
    match etp::servers(ui::text(&payload["preferences"], "serversJSON")) {
        Ok(servers) => {
            fetch(&servers, state, more).await;
            Ok(server_view(state))
        }
        Err(error) => {
            let mut view = ui::View::default();
            let actions = [
                view.action("Open Settings", "settings", Value::Null),
                view.action("Check Again", "refresh", Value::Null),
            ];
            let markdown = format!(
                "# Set up your servers\n\n{}\n\nTurn on the ETP/FTP server in Everything on the other computer, then enter a list like this in the settings:\n\n```\n[{{\"name\": \"NAS\", \"host\": \"192.168.0.10\", \"port\": 21, \"user\": \"me\", \"pass\": \"...\"}}]\n```",
                ui::escape_markdown(&error)
            );
            let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
            Ok(shared::finish(view, state, "Everything Servers", root))
        }
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match command {
        "evy" => evy(ctx, op, payload, state).await,
        _ => search_everything(ctx, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_text_cannot_become_an_option() {
        for (text, expected) in [
            ("report", "report"),
            ("-export-csv C:\\x", "\"-\"export-csv C:\\x"),
            ("a /b -c", "a \"/\"b \"-\"c"),
            ("a-b c/d", "a-b c/d"),
            ("\"two words -x\" y", "\"two words -x\" y"),
            ("\"open", "\"open\""),
            ("line\nbreak\t-x", "line break \"-\"x"),
            ("отчёт 📄", "отчёт 📄"),
            ("", ""),
        ] {
            assert_eq!(search_terms(text), expected);
        }
    }

    #[test]
    fn exports_are_read_whatever_the_names_hold() {
        let csv = "\u{feff}Filename\r\n\"C:\\a, b\\\"\"c\"\".txt\"\r\nC:\\Фото\\кот 🐈.jpg\r\n\r\n";
        assert_eq!(csv_paths(csv), ["C:\\a, b\\\"c\".txt", "C:\\Фото\\кот 🐈.jpg"]);
        assert_eq!(csv_paths("Size,Filename\n12,\"C:\\x\"\n"), ["C:\\x"]);
        assert_eq!(csv_paths("C:\\no header\n"), ["C:\\no header"]);
        assert!(csv_paths("Filename\r\n").is_empty() && csv_paths("").is_empty());
    }

    #[test]
    fn commands_split_on_unquoted_spaces() {
        assert_eq!(split_command("\"C:\\Program Files\\X\\a.exe\" -o  %s"), ["C:\\Program Files\\X\\a.exe", "-o", "%s"]);
        assert_eq!(split_command("-instance \"\" 1.5a"), ["-instance", "", "1.5a"]);
        assert!(split_command("  ").is_empty());
    }

    #[test]
    fn folders_come_first_and_the_filter_ignores_case() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["Beta.txt", "alpha.txt", "ГАММА.txt"] {
            std::fs::write(dir.path().join(file), "x").unwrap();
        }
        std::fs::create_dir(dir.path().join("zeta")).unwrap();
        let names = |filter: &str| {
            let (rows, _) = browse(dir.path(), filter).unwrap();
            rows.iter().map(|r| r["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(names(""), ["zeta", "alpha.txt", "Beta.txt", "ГАММА.txt"]);
        assert_eq!(names("гам"), ["ГАММА.txt"]);
        assert!(browse(&dir.path().join("missing"), "").is_err());
    }
}
