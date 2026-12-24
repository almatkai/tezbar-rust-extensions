//! BCUninstaller: the installed applications, a queue, and one uninstall for all of it. The work is
//! done by the user's own copy of BC Uninstaller.
mod catalog;
mod job;
mod processes;

use crate::{detached::Launch, kit, places};
use catalog::App;
use job::Outcome;
use processes::Running;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "Uninstall Applications";
const FILE: &str = "BCU-console.exe";
/// Windows' answer when a program can only run with administrator rights.
const NEEDS_RIGHTS: i32 = 740;

// ------------------------------------------------------------------ BC Uninstaller

/// The console program that belongs to the path in the settings.
fn console(chosen: &str) -> Result<PathBuf, String> {
    if chosen.is_empty() {
        return Err("Install BC Uninstaller from bcuninstaller.com and enter its folder in the extension settings.".into());
    }
    let path = PathBuf::from(places::expand(chosen));
    let name = places::name(&path).to_lowercase();
    let folder = if name.ends_with(".exe") { path.parent().map(Path::to_owned).unwrap_or_default() } else { path.clone() };
    let mut candidates = vec![folder.join(FILE), folder.join("win-x64").join(FILE)];
    if name == FILE.to_lowercase() {
        candidates = vec![path];
    }
    let found = candidates.into_iter().find(|path| path.is_absolute() && path.is_file());
    found.ok_or_else(|| format!("There is no {FILE} in {}. Enter the folder of BC Uninstaller in the extension settings.", folder.display()))
}

fn work_folder(parent: &Path) -> Result<tempfile::TempDir, String> {
    std::fs::create_dir_all(parent).and_then(|()| tempfile::Builder::new().prefix("bcu-").tempdir_in(parent)).map_err(|e| e.to_string())
}

fn ended(code: Option<u32>) -> Result<(), String> {
    match code {
        Some(0) => Ok(()),
        Some(1223) => Err("BC Uninstaller was cancelled".into()),
        Some(code) => Err(format!("BC Uninstaller ended with code {code}")),
        None => Err("BC Uninstaller was stopped".into()),
    }
}

/// Asks BC Uninstaller for its list. That only reads, so it needs no rights by default.
async fn scan(program: &Path, folder: &Path, rights: bool) -> Result<Vec<App>, String> {
    let limit = Duration::from_secs(240);
    let folder = work_folder(folder)?;
    let file = folder.path().join("applications.xml");
    let arguments = ["export", &file.to_string_lossy(), "/Q", "/U"];
    if rights {
        ended(Some(Launch::new(program, &arguments).elevated(Some(limit)).await?))?;
    } else {
        let mut command = tokio::process::Command::new(program);
        command.args(arguments).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        command.creation_flags(0x0800_0000).kill_on_drop(true);
        let done = tokio::time::timeout(limit, command.status()).await.map_err(|_| "BC Uninstaller did not finish within four minutes")?;
        let status = done.map_err(|e| match e.raw_os_error() {
            Some(NEEDS_RIGHTS) => "BC Uninstaller needs administrator rights to list applications".into(),
            _ => format!("BC Uninstaller could not start: {e}"),
        })?;
        ended(status.code().map(|code| code as u32))?;
    }
    kit::blocking(move || {
        let bytes = std::fs::read(&file).map_err(|_| "BC Uninstaller wrote no list of applications")?;
        if bytes.len() > 64 << 20 {
            return Err("The list of applications is too large".into());
        }
        let apps = catalog::parse(&String::from_utf8_lossy(&bytes))?;
        drop(folder);
        if apps.is_empty() { Err("BC Uninstaller found no applications".into()) } else { Ok(apps) }
    })
    .await?
}

async fn uninstall(program: &Path, folder: &Path, apps: &[App], leftovers: bool) -> Result<(), String> {
    let folder = work_folder(folder)?;
    let file = folder.path().join("queued-apps.bcul");
    std::fs::write(&file, catalog::uninstall_list(apps)).map_err(|e| e.to_string())?;
    let file = file.to_string_lossy();
    let mut arguments = vec!["uninstall", &file, "/Q", "/U"];
    if leftovers {
        arguments.push("/J=VeryGood");
    }
    let mut launch = Launch::new(program, &arguments);
    // Its window shows the progress, and closing it is the way to stop.
    launch.console = true;
    ended(Some(launch.elevated(Some(Duration::from_secs(4 * 3600))).await?))
}

/// The words for what is left after an uninstall.
fn summary(wanted: &[App], now: &[App]) -> (String, bool) {
    let left: Vec<&str> = wanted.iter().filter(|app| now.iter().any(|other| other.id == app.id)).map(|app| app.name.as_str()).collect();
    if left.is_empty() {
        return (format!("{} uninstalled", kit::plural(wanted.len(), "application", "applications")), true);
    }
    (format!("{} of {} still installed: {}", left.len(), wanted.len(), some(&left)), false)
}

/// The first few names of a list.
fn some(names: &[&str]) -> String {
    let more = names.len().saturating_sub(8);
    let shown = names.iter().take(8).map(|name| ui::clean_line(name, 80)).collect::<Vec<_>>().join(", ");
    if more > 0 { format!("{shown} and {more} more") } else { shown }
}

fn program_names(programs: &[Running]) -> String {
    let mut names: Vec<String> = programs.iter().map(|p| places::name(&p.path)).collect();
    names.sort();
    names.dedup();
    some(&names.iter().map(String::as_str).collect::<Vec<_>>())
}

// ------------------------------------------------------------------ starting work

async fn start_scan(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let program = match console(&kit::path_setting(payload, "bcuPath")) {
        Ok(program) => program,
        Err(reason) => {
            state["waiting"] = json!(false);
            return Ok(kit::missing(state, TITLE, "BC Uninstaller was not found", &reason, &[("Download BC Uninstaller", "web")]));
        }
    };
    let (folder, rights) = (ctx.paths.data_dir.join("work"), state["rights"] == true);
    job::start(ctx, 0, async move {
        match scan(&program, &folder, rights).await {
            Ok(apps) => Outcome { apps: Some(apps), ..Outcome::default() },
            Err(reason) => Outcome { apps: Some(vec![]), error: Some(reason), ..Outcome::default() },
        }
    })
    .await?;
    Ok(draw(state))
}

async fn uninstall_queue(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let queued = queued(state);
    if queued.is_empty() {
        return Err("Add applications to the queue first".into());
    }
    let program = console(&kit::path_setting(payload, "bcuPath"))?;
    let leftovers = kit::switch(payload, "autoRemoveHighConfidenceJunk", false);
    let folders: Vec<PathBuf> = queued.iter().filter_map(|app| processes::own_folder(&app.location)).collect();
    let look = folders.clone();
    let open = kit::blocking(move || processes::running(&look)).await??;

    let names: Vec<&str> = queued.iter().map(|app| app.name.as_str()).collect();
    let loud = queued.iter().filter(|app| !app.quiet).count();
    let mut detail = vec![format!("{}.", some(&names))];
    if loud > 0 {
        detail.push(format!("{} may ask questions.", kit::plural(loud, "uninstaller", "uninstallers")));
    }
    if leftovers {
        detail.push("Files and settings that are clearly left over are removed too.".into());
    }
    if !open.is_empty() {
        detail.push(format!("These programs still run and are closed first, without saving: {}.", program_names(&open)));
    }
    let title = format!("Uninstall {}?", kit::plural(queued.len(), "application", "applications"));
    let button = if open.is_empty() { "Uninstall" } else { "Close Programs and Uninstall" };
    if !kit::confirm(ctx, &title, &detail.join(" "), button).await? {
        return Ok(sdk::unchanged());
    }

    let (folder, rights) = (ctx.paths.data_dir.join("work"), state["rights"] == true);
    job::start(ctx, queued.len(), async move {
        let failed = |reason: String| Outcome { notice: Some((reason, false)), ..Outcome::default() };
        // Only what the question named is closed. Something started since then stays open.
        let closed = kit::blocking(move || open.into_iter().filter(|program| !processes::end(program)).collect::<Vec<_>>()).await;
        match closed {
            Err(reason) => return failed(reason),
            Ok(left) if !left.is_empty() => return failed(format!("Nothing was uninstalled, because these programs could not be closed: {}", program_names(&left))),
            Ok(_) => {}
        }
        if let Err(reason) = uninstall(&program, &folder, &queued, leftovers).await {
            return failed(reason);
        }
        match scan(&program, &folder, rights).await {
            Ok(apps) => Outcome { notice: Some(summary(&queued, &apps)), apps: Some(apps), error: None },
            Err(reason) => Outcome { apps: Some(vec![]), error: Some(reason), notice: Some(("The uninstall is over, but the new list could not be read".into(), false)) },
        }
    })
    .await?;
    Ok(draw(state))
}

// ------------------------------------------------------------------ screens

fn apps(state: &Value) -> Vec<App> {
    serde_json::from_value(state["rows"].clone()).unwrap_or_default()
}

fn is_queued(state: &Value, id: &str) -> bool {
    state["queue"].as_array().is_some_and(|queue| queue.iter().any(|known| known == id))
}

fn queued(state: &Value) -> Vec<App> {
    apps(state).into_iter().filter(|app| app.filter.is_some() && is_queued(state, &app.id)).collect()
}

fn busy(state: &mut Value, uninstalling: usize) -> Value {
    let root = if uninstalling > 0 {
        let count = kit::plural(uninstalling, "application", "applications");
        let text = format!("# Uninstalling {count}…\n\nBC Uninstaller works in its own window; close that window to stop it. This goes on when you close the command.");
        ui::node("Detail", json!({"markdown": text, "isLoading": true, "actionIds": []}), vec![])
    } else {
        let note = kit::nothing("Reading the installed applications…", "BC Uninstaller needs a moment for this.", &[]);
        ui::node("List", json!({"isLoading": true, "searchBarPlaceholder": "Search installed software", "__hasServerSearch": true, "filtering": false}), vec![note])
    };
    state["waiting"] = json!(true);
    View::default().finish(state, TITLE, root)
}

/// Takes over what a finished job brought, or shows that one still runs.
fn draw(state: &mut Value) -> Value {
    let mut notice = None;
    if let Some(job) = job::current().filter(|_| state["waiting"] != false) {
        let Some(outcome) = job.result() else { return busy(state, job.uninstalling) };
        if let Some(apps) = outcome.apps {
            state["queue"] = apps.iter().filter(|app| is_queued(state, &app.id)).map(|app| app.id.as_str()).collect();
            state["rows"] = json!(apps);
        }
        state["error"] = json!(outcome.error);
        notice = outcome.notice;
        state["waiting"] = json!(false);
    }
    let reply = list(state);
    match notice {
        Some((text, success)) => kit::with_notice(reply, &text, success),
        None => reply,
    }
}

fn list(state: &mut Value) -> Value {
    let all = apps(state);
    let query = ui::text(state, "query").to_owned();
    let mut view = View::default();
    let uninstall = view.action("Uninstall Queued Apps", "uninstall", Value::Null);
    let clear = view.action("Clear Queue", "clear", Value::Null);
    let refresh = view.action("Refresh Applications", "reload", Value::Null);
    let rights = view.action("Refresh as Administrator", "rights", Value::Null);
    let settings = view.action("Open Settings", "settings", Value::Null);
    let found: Vec<&App> = all.iter().filter(|a| kit::matches(&query, &format!("{} {} {}", a.name, a.publisher, a.version))).collect();
    let limit = kit::shown(state);
    let waiting = queued(state);
    let mut rows = vec![];
    if !waiting.is_empty() {
        let names: Vec<&str> = waiting.iter().map(|app| app.name.as_str()).collect();
        let title = format!("{} in the queue", kit::plural(waiting.len(), "application", "applications"));
        rows.push(kit::row("queue", &title, &some(&names), "List", &[], vec![uninstall.clone(), clear.clone(), refresh.clone()]));
    }
    if let Some(reason) = state["error"].as_str() {
        rows.push(kit::nothing("The applications could not be read", reason, &[refresh, rights, settings]));
    } else if found.is_empty() {
        let detail = if all.is_empty() { "Refresh the list to try again." } else { "No application fits this search." };
        let actions = vec![refresh];
        rows.push(if rows.is_empty() { kit::nothing("No applications found", detail, &actions) } else { kit::row("none", "No applications found", detail, "MagnifyingGlass", &[], actions) });
    } else {
        for (index, app) in found.iter().take(limit).enumerate() {
            let inside = is_queued(state, &app.id);
            let mut actions = vec![];
            if app.filter.is_some() {
                actions.push(view.action(if inside { "Remove From Queue" } else { "Add to Queue" }, "toggle", app.id.as_str()));
            }
            let mut notes = vec![app.version.as_str()];
            if inside {
                notes.insert(0, "Queued");
            } else if app.filter.is_none() {
                notes.insert(0, "Cannot be told apart from another entry");
            }
            actions.extend([uninstall.clone(), clear.clone(), refresh.clone(), rights.clone()]);
            rows.push(kit::row(&format!("app-{index}"), &app.name, &app.publisher, if inside { "CheckCircle" } else { "AppWindow" }, &notes, actions));
        }
    }
    view.finish(state, TITLE, kit::list("Search installed software", rows, found.len() > limit))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({});
            if let Some(job) = job::unfinished() {
                job::watch(ctx, &job)?;
                let mut reply = draw(state);
                if state["waiting"] == false && state["rows"].is_null() {
                    // The job failed before this view was opened, so there is no list to show yet.
                    let notice = reply["effects"].take();
                    state["waiting"] = Value::Null;
                    reply = start_scan(ctx, payload, state).await?;
                    reply["effects"] = notice;
                }
                return Ok(reply);
            }
            start_scan(ctx, payload, state).await
        }
        "extension:refresh-session" if state["waiting"] == true => Ok(draw(state)),
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(sdk::unchanged()) };
            match verb.as_str() {
                "settings" => kit::open_settings(ctx).await,
                "web" => ui::open_url(ctx, "https://www.bcuninstaller.com/").await,
                "uninstall" => {
                    state["waiting"] = json!(true);
                    let reply = uninstall_queue(ctx, payload, state).await?;
                    if reply["mode"] != "view" {
                        state["waiting"] = json!(false);
                    }
                    Ok(reply)
                }
                "toggle" => {
                    let inside = data.as_str().is_some_and(|id| is_queued(state, id));
                    let mut queue = state["queue"].as_array().cloned().unwrap_or_default();
                    queue.retain(|id| *id != data);
                    if !inside {
                        queue.push(data);
                    }
                    state["queue"] = json!(queue);
                    Ok(list(state))
                }
                "clear" => {
                    state["queue"] = json!([]);
                    Ok(kit::with_notice(list(state), "The queue is empty", true))
                }
                _ => {
                    state["rights"] = json!(verb == "rights" || state["rights"] == true);
                    state["waiting"] = json!(true);
                    start_scan(ctx, payload, state).await
                }
            }
        }
        // Text typed while the view waits counts too, once the list is there.
        _ if (state["waiting"] == true || state["rows"].is_array()) && kit::moved(op, payload, state) => Ok(draw(state)),
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_console_program_is_found_from_every_path() {
        let temp = tempfile::tempdir().unwrap();
        let inner = temp.path().join("win-x64");
        std::fs::create_dir(&inner).unwrap();
        let text = |path: &Path| path.to_string_lossy().into_owned();
        assert!(console(&text(temp.path())).is_err_and(|reason| reason.contains("There is no BCU-console.exe")));
        std::fs::write(inner.join(FILE), "").unwrap();
        for given in [temp.path().to_owned(), temp.path().join("BCUninstaller.exe"), inner.clone(), inner.join("bcu-console.EXE")] {
            assert!(console(&text(&given)).is_ok(), "{}", given.display());
        }
        assert!(console("").is_err() && console("win-x64").is_err() && console(&text(&temp.path().join(FILE))).is_err());
    }

    #[test]
    fn what_is_left_is_named() {
        let app = |id: &str| App { id: id.into(), name: format!("Имя {id}"), publisher: String::new(), version: String::new(), location: String::new(), quiet: true, filter: None };
        assert_eq!(summary(&[app("1"), app("2")], &[app("3")]), ("2 applications uninstalled".into(), true));
        assert_eq!(summary(&[app("1"), app("2")], &[app("2")]), ("1 of 2 still installed: Имя 2".into(), false));
        assert_eq!(some(&["a"; 10]), "a, a, a, a, a, a, a, a and 2 more");
    }
}
