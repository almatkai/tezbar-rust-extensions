//! WinSCP: saved sites and workspaces from WinSCP.ini or the registry.
use crate::{
    detached::Launch,
    kit, places,
    programs::unescape,
    registry::{self, Hive},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "WinSCP Sessions";
const SESSIONS: &str = r"Software\Martin Prikryl\WinSCP 2\Sessions";
const DOWNLOAD: &str = "https://winscp.net/eng/download.php";

/// A site as WinSCP keeps it. Other values, the password above all, are never taken over.
#[derive(Debug, Default)]
struct Stored {
    id: String,
    host: String,
    user: String,
    protocol: String,
    workspace: String,
}

impl Stored {
    fn set(&mut self, name: &str, value: &str) {
        let place = match name {
            "HostName" => &mut self.host,
            "UserName" => &mut self.user,
            "FSProtocol" => &mut self.protocol,
            "IsWorkspace" => &mut self.workspace,
            _ => return,
        };
        *place = value.trim().to_owned();
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Site {
    /// The name with `%XX`, as WinSCP expects it on the command line.
    id: String,
    name: String,
    about: String,
    workspace: bool,
}

fn scheme(number: &str) -> &'static str {
    match number {
        "0" => "scp",
        "5" => "ftp",
        "6" => "webdav",
        "7" => "s3",
        // 1 and 2 are SFTP, and so is a missing value.
        _ => "sftp",
    }
}

/// Sites that can be opened. The parts of a workspace become one row.
fn sites(stored: Vec<Stored>) -> Vec<Site> {
    let mut found: Vec<Site> = vec![];
    let mut parts: Vec<(String, usize)> = vec![];
    for mut entry in stored {
        // WinSCP marks names in UTF-8 this way but does not accept the mark on its command line.
        if entry.id.get(..9).is_some_and(|mark| mark.eq_ignore_ascii_case("%EF%BB%BF")) {
            entry.id.drain(..9);
        }
        if entry.id.is_empty() || entry.id == "Default%20Settings" || entry.id.starts_with(['/', '-']) {
            continue;
        }
        let member = !matches!(entry.workspace.as_str(), "" | "0");
        if let Some((workspace, _)) = entry.id.rsplit_once('/').filter(|_| member) {
            match parts.iter_mut().find(|(id, _)| id == workspace) {
                Some((_, count)) => *count += 1,
                None => parts.push((workspace.to_owned(), 1)),
            }
        } else if !entry.host.is_empty() {
            let user = if entry.user.is_empty() { String::new() } else { format!("{}@", entry.user) };
            let about = format!("{}://{user}{}", scheme(&entry.protocol), entry.host);
            found.push(Site { name: unescape(&entry.id), id: entry.id, about, workspace: false });
        }
    }
    for (id, count) in parts {
        let about = format!("Workspace with {}", kit::plural(count, "session", "sessions"));
        found.push(Site { name: unescape(&id), id, about, workspace: true });
    }
    found.sort_by_cached_key(|site| site.name.to_lowercase());
    found
}

fn in_file(text: &str) -> Vec<Stored> {
    let mut found: Vec<Stored> = vec![];
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            let id = section.strip_prefix("Sessions\\").filter(|id| !id.is_empty());
            inside = id.is_some();
            found.extend(id.map(|id| Stored { id: id.to_owned(), ..Stored::default() }));
        } else if let (true, Some((name, value)), Some(site)) = (inside, line.split_once('='), found.last_mut()) {
            site.set(name, value);
        }
    }
    found
}

fn in_registry() -> Result<Vec<Stored>, String> {
    let read = |id: String| {
        let key = format!(r"{SESSIONS}\{id}");
        let mut site = Stored { id, ..Stored::default() };
        for name in ["HostName", "UserName", "FSProtocol", "IsWorkspace"] {
            if let Ok(Some(value)) = registry::value(Hive::User, &key, name) {
                site.set(name, &value);
            }
        }
        site
    };
    Ok(registry::subkeys(Hive::User, SESSIONS)?.into_iter().map(read).collect())
}

/// WinSCP prefers a settings file next to itself, then one in the user's folder, then the registry.
fn load_sites(program: &Path) -> Result<Vec<Site>, String> {
    let files = [program.with_file_name("WinSCP.ini"), places::roaming_data().join("WinSCP.ini")];
    let Some(file) = files.iter().find(|file| file.is_file()) else { return Ok(sites(in_registry()?)) };
    if file.metadata().is_ok_and(|about| about.len() > 32 << 20) {
        return Err("WinSCP.ini is too large to read".into());
    }
    let bytes = std::fs::read(file).map_err(|e| format!("WinSCP.ini could not be read: {e}"))?;
    Ok(sites(in_file(String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}'))))
}

fn find(chosen: &str) -> Result<PathBuf, String> {
    const FILE: &str = "WinSCP.exe";
    if !chosen.is_empty() {
        let path = PathBuf::from(places::expand(chosen));
        let path = if path.is_dir() { path.join(FILE) } else { path };
        let good = path.is_absolute() && path.is_file();
        return if good { Ok(path) } else { Err(format!("There is no WinSCP.exe in {chosen}. Choose its folder in the extension settings.")) };
    }
    let mut folders = vec![places::local_data().join("Programs")];
    folders.extend(places::program_files());
    let installed = folders.into_iter().map(|folder| folder.join("WinSCP").join(FILE)).find(|path| path.is_file());
    installed.or_else(|| places::program(FILE)).ok_or_else(|| "Install WinSCP, or choose its folder in the extension settings. Searched: the usual program folders and the PATH.".into())
}

fn draw(state: &mut Value) -> Value {
    let all: Vec<Site> = serde_json::from_value(state["rows"].clone()).unwrap_or_default();
    let query = ui::text(state, "query").to_owned();
    let mut view = View::default();
    let found: Vec<&Site> = all.iter().filter(|s| kit::matches(&query, &format!("{} {}", s.name, s.about))).collect();
    let limit = kit::shown(state);
    let mut rows = vec![];
    if let Some(reason) = state["error"].as_str() {
        let actions = [view.action("Try Again", "reload", Value::Null), view.action("Open WinSCP", "start", Value::Null)];
        let detail = format!("{reason}. If this stays, let WinSCP keep its settings in an INI file: Options, Preferences, Storage.");
        rows.push(kit::nothing("Your sites could not be read", &detail, &actions));
    } else if found.is_empty() {
        let actions = [view.action("Refresh", "reload", Value::Null), view.action("Open WinSCP", "start", Value::Null)];
        let detail = if all.is_empty() { "Save a site in WinSCP and it appears here." } else { "No site fits this search." };
        rows.push(kit::nothing("No sites found", detail, &actions));
    } else {
        let mut listed = vec![];
        for (index, site) in found.iter().take(limit).enumerate() {
            let actions = vec![
                view.action("Launch Session", "launch", json!([site.id])),
                view.action("Launch in New Instance", "launch", json!([site.id, "/newinstance"])),
                view.action("Copy Address", "copy", site.about.as_str()),
                view.action("Refresh Sessions", "reload", Value::Null),
            ];
            let icon = if site.workspace { "Window" } else { "HardDrive" };
            listed.push(kit::row(&format!("site-{index}"), &site.name, &site.about, icon, &[], actions));
        }
        rows.push(ui::section(&kit::plural(found.len(), "Site", "Sites"), listed));
    }
    view.finish(state, TITLE, kit::list("Search sites", rows, found.len() > limit))
}

async fn load(payload: &Value, state: &mut Value) -> CoreResult {
    let chosen = kit::path_setting(payload, "programPath");
    let loaded = kit::blocking(move || {
        let program = find(&chosen)?;
        let list = load_sites(&program);
        Ok::<_, String>((program, list))
    });
    let (program, list) = match loaded.await? {
        Ok(found) => found,
        Err(reason) => return Ok(kit::missing(state, TITLE, "WinSCP was not found", &reason, &[("Download WinSCP", "web")])),
    };
    state["program"] = json!(program.to_string_lossy());
    state["error"] = json!(list.as_ref().err());
    state["rows"] = json!(list.unwrap_or_default());
    Ok(draw(state))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:run-command" {
        *state = json!({});
        return load(payload, state).await;
    }
    if op != "extension:invoke-action" {
        let drawn = kit::moved(op, payload, state) && state["rows"].is_array();
        return Ok(if drawn { draw(state) } else { sdk::unchanged() });
    }
    let Some((verb, data)) = ui::route(state, payload) else { return Ok(sdk::unchanged()) };
    match verb.as_str() {
        "settings" => kit::open_settings(ctx).await,
        "web" => ui::open_url(ctx, DOWNLOAD).await,
        "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Address copied").await,
        "launch" | "start" => {
            let arguments: Vec<String> = serde_json::from_value(data).unwrap_or_default();
            let launch = Launch::new(&PathBuf::from(ui::text(state, "program")), &arguments);
            kit::start_hidden(ctx, launch.start(), "WinSCP opened").await
        }
        _ => load(payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ini_file_becomes_a_list_of_sites() {
        let text = "[Configuration]\r\nHostName=no\r\n[Sessions\\Default%20Settings]\r\nHostName=x\r\n\
            [Sessions\\Prod/My%20Site]\r\nHostName=example.com\r\nUserName=me=you\r\nPassword=A35C\r\nFSProtocol=5\r\n\
            [Sessions\\%EF%BB%BF%D0%96]\r\nHostName=ж.рф\r\n[Sessions\\Empty]\r\nUserName=x\r\n\
            [Sessions\\Desk/0000]\r\nHostName=a\r\nIsWorkspace=1\r\n[Sessions\\Desk/0001]\r\nHostName=b\r\nIsWorkspace=1\r\n\
            [Other]\r\nHostName=never\r\n[Sessions\\Folder/0000]\r\nHostName=c\r\nIsWorkspace=0\r\nFSProtocol=7";
        let found = sites(in_file(text));
        let shown: Vec<_> = found.iter().map(|s| (s.name.as_str(), s.about.as_str(), s.id.as_str())).collect();
        assert_eq!(
            shown,
            [
                ("Desk", "Workspace with 2 sessions", "Desk"),
                ("Folder/0000", "s3://c", "Folder/0000"),
                ("Prod/My Site", "ftp://me=you@example.com", "Prod/My%20Site"),
                ("Ж", "sftp://ж.рф", "%D0%96"),
            ]
        );
        assert!(!format!("{found:?}").contains("A35C"));
        assert!(sites(in_file("")).is_empty() && sites(in_file("[Sessions\\]\nHostName=x\n[\n]\n=\n")).is_empty());
    }
}
