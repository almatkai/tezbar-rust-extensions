//! HeidiSQL Sessions: saved connections from the registry, a portable settings file, or the
//! settings of the macOS version. Only names and kinds of databases are read, never passwords.
use crate::kit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "HeidiSQL Sessions";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Session {
    /// The full name, with `\` between folders.
    id: String,
    database: String,
}

impl Session {
    fn new(id: &str, kind: Option<&str>) -> Self {
        Self { id: id.to_owned(), database: database(kind.unwrap_or_default()).to_owned() }
    }

    fn parts(&self) -> (&str, &str) {
        self.id.rsplit_once('\\').unwrap_or(("", &self.id))
    }
}

/// HeidiSQL numbers its kinds of connections.
fn database(kind: &str) -> &'static str {
    match kind.trim().parse::<u32>() {
        Ok(0..=2 | 16) => "MySQL or MariaDB",
        Ok(3..=7) => "SQL Server",
        Ok(8 | 9) => "PostgreSQL",
        Ok(10 | 17) => "SQLite",
        Ok(11) => "ProxySQL",
        Ok(12 | 13) => "InterBase",
        Ok(14 | 15) => "Firebird",
        _ => "",
    }
}

#[cfg(windows)]
mod system {
    use super::Session;
    use crate::{
        detached::Launch,
        programs::{self, Wanted},
        registry::{self, Hive},
    };
    use std::collections::BTreeMap;
    use std::io::{BufRead, BufReader};
    use std::path::{Path, PathBuf};

    const SERVERS: &str = r"Software\HeidiSQL\Servers";
    const HEIDI: Wanted = Wanted { file: "heidisql.exe", scoop: "heidisql", name: "HeidiSQL", uninstall: "HeidiSQL_is1" };

    pub fn resolve(chosen: &str) -> Result<PathBuf, String> {
        programs::resolve(chosen, &HEIDI)
    }

    pub async fn open(program: &Path, session: Option<&str>) -> Result<(), String> {
        let arguments: Vec<&str> = session.map(|name| vec!["-d", name]).unwrap_or_default();
        Launch::new(program, &arguments).start().await
    }

    /// Without the file next to it, HeidiSQL keeps its sessions in the registry.
    pub fn sessions(program: &Path, portable: bool) -> Result<Vec<Session>, String> {
        let file = program.with_file_name("portable_settings.txt");
        if !portable && !file.is_file() {
            return in_registry();
        }
        let open = std::fs::File::open(&file).map_err(|_| "There is no portable_settings.txt next to HeidiSQL. Turn off portable mode in the extension settings.")?;
        in_file(BufReader::new(open))
    }

    fn in_registry() -> Result<Vec<Session>, String> {
        let mut found = vec![];
        let mut open: Vec<(String, usize)> = registry::subkeys(Hive::User, SERVERS)?.into_iter().map(|key| (key, 0)).collect();
        while let Some((id, depth)) = open.pop() {
            let key = format!(r"{SERVERS}\{id}");
            if let Ok(Some(_)) = registry::value(Hive::User, &key, "Host") {
                let kind = registry::value(Hive::User, &key, "NetType").ok().flatten();
                found.push(Session::new(&id, kind.as_deref()));
            } else if depth < 16 && found.len() < 10_000 {
                // A folder. One that cannot be read is left out.
                let inside = registry::subkeys(Hive::User, &key).unwrap_or_default();
                open.extend(inside.into_iter().map(|name| (format!(r"{id}\{name}"), depth + 1)));
            }
        }
        Ok(found)
    }

    /// Each line is `Servers\<session>\<setting>`, a type and a value. The history of queries is in
    /// the same file, so lines are looked at one by one and dropped.
    fn in_file(mut lines: impl BufRead) -> Result<Vec<Session>, String> {
        let mut found: BTreeMap<String, (bool, Option<String>)> = BTreeMap::new();
        let mut line = vec![];
        loop {
            line.clear();
            if lines.read_until(b'\n', &mut line).map_err(|e| format!("The portable settings could not be read: {e}"))? == 0 {
                break;
            }
            let line = String::from_utf8_lossy(&line);
            let Some((id, setting, value)) = setting(line.trim_start_matches('\u{feff}').trim_end_matches(['\r', '\n'])) else { continue };
            let entry = found.entry(id.to_owned()).or_default();
            if setting.eq_ignore_ascii_case("Host") {
                entry.0 = true;
            } else {
                entry.1 = Some(value.to_owned());
            }
        }
        let found = found.into_iter().filter(|(_, (host, _))| *host);
        Ok(found.map(|(id, (_, kind))| Session::new(&id, kind.as_deref())).collect())
    }

    /// The session, the setting and its value, for the two settings that matter here.
    fn setting(line: &str) -> Option<(&str, &str, &str)> {
        let rest = line.get(8..).filter(|_| line[..8].eq_ignore_ascii_case("Servers\\"))?;
        let mark = if rest.contains("<|||>") { "<|||>" } else { "\t" };
        let mut parts = rest.splitn(3, mark);
        let (path, _kind, value) = (parts.next()?, parts.next()?, parts.next()?);
        let (id, name) = path.rsplit_once('\\')?;
        let wanted = name.eq_ignore_ascii_case("Host") || name.eq_ignore_ascii_case("NetType");
        (wanted && !id.is_empty()).then_some((id, name, value))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn both_kinds_of_portable_files_are_read() {
            let text = "\u{feff}Language\t1\tde\r\n\
                Servers\\Работа\\Прод\\Host\t1\tdb.example\r\n\
                Servers\\Работа\\Прод\\NetType\t3\t8\r\n\
                Servers\\Работа\\Прод\\Password\t1\tsecret\r\n\
                Servers\\New<|||>1<|||>x\n\
                servers\\New\\host<|||>1<|||>\n\
                Servers\\New\\NetType<|||>3<|||>10\n\
                Servers\\Tunnel\\SSHhost<|||>1<|||>x\n\
                Servers\\Tunnel\\QueryHistory\\5<|||>1<|||>select '\\Host\t1\tx'\n";
            let found = in_file(text.as_bytes()).unwrap();
            assert_eq!(found, [Session::new("New", Some("10")), Session::new(r"Работа\Прод", Some("8"))]);
            assert_eq!(in_file(&b"\xff\xfe\n\nServers\\\nServ"[..]).unwrap(), []);
        }
    }
}

#[cfg(not(windows))]
mod system {
    use super::Session;
    use crate::places;
    use serde_json::Value;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::time::Duration;

    pub fn resolve(chosen: &str) -> Result<PathBuf, String> {
        if chosen.is_empty() {
            let folders = [places::machine("Applications"), places::home().join("Applications")];
            let found = folders.into_iter().map(|folder| folder.join("heidisql.app")).find(|app| app.is_dir());
            return found.ok_or_else(|| "Install HeidiSQL, or choose heidisql.app in the extension settings. Searched: the Applications folders.".into());
        }
        // The program inside the application may have been chosen as well.
        let path = Path::new(chosen);
        let app = path.ancestors().find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")));
        app.filter(|app| app.is_dir()).map(Path::to_owned).ok_or_else(|| format!("{chosen} is not an application. Choose heidisql.app in the extension settings."))
    }

    /// macOS itself starts the application, so it stays open when the command closes.
    pub async fn open(program: &Path, session: Option<&str>) -> Result<(), String> {
        let open = places::program("open").ok_or("The program open was not found")?;
        let mut command = tokio::process::Command::new(open);
        command.arg("-n").arg("-a").arg(program).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        if let Some(session) = session {
            // This version of HeidiSQL separates folders with a slash.
            command.args(["--args", "-d", &session.replace('\\', "/")]);
        }
        let done = tokio::time::timeout(Duration::from_secs(15), command.status()).await;
        let status = done.map_err(|_| "HeidiSQL did not start in time")?.map_err(|e| e.to_string())?;
        if status.success() { Ok(()) } else { Err(format!("{} could not be opened", places::name(program))) }
    }

    pub fn sessions(_program: &Path, _portable: bool) -> Result<Vec<Session>, String> {
        let file = places::home().join(".config").join("heidisql").join("settings.json");
        let text = match std::fs::read(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(format!("HeidiSQL's settings could not be read: {e}")),
        };
        let all: Value = serde_json::from_slice(&text).map_err(|_| "HeidiSQL's settings file is damaged")?;
        let mut found = vec![];
        collect(&all["Servers"], "", 0, &mut found);
        Ok(found)
    }

    fn collect(folder: &Value, path: &str, depth: usize, found: &mut Vec<Session>) {
        for (name, value) in folder.as_object().into_iter().flatten().filter(|(_, value)| value.is_object()) {
            let id = if path.is_empty() { name.clone() } else { format!(r"{path}\{name}") };
            if value["Host"].is_string() {
                let kind = &value["NetType"];
                found.push(Session::new(&id, Some(&kind.as_str().map_or_else(|| kind.to_string(), str::to_owned))));
            } else if depth < 16 {
                collect(value, &id, depth + 1, found);
            }
        }
    }
}

fn draw(payload: &Value, state: &mut Value) -> Value {
    let all: Vec<Session> = serde_json::from_value(state["rows"].clone()).unwrap_or_default();
    let query = ui::text(state, "query").to_owned();
    let mut view = View::default();
    let mut rows = vec![];
    if kit::switch(payload, "showOpenEntry", true) && kit::matches(&query, "Open HeidiSQL") {
        let actions = vec![view.action("Open HeidiSQL", "open", Value::Null), view.action("Open Settings", "settings", Value::Null)];
        rows.push(kit::row("open", "Open HeidiSQL", "Without a session", "AppWindow", &[], actions));
    }
    if let Some(reason) = state["error"].as_str() {
        let actions = vec![view.action("Try Again", "reload", Value::Null), view.action("Open Settings", "settings", Value::Null)];
        rows.push(kit::row("error", "Saved sessions could not be read", reason, "Warning", &[], actions));
    }
    let found: Vec<&Session> = all.iter().filter(|s| kit::matches(&query, &format!("{} {}", s.id, s.database))).collect();
    let limit = kit::shown(state);
    let mut listed = vec![];
    for (index, session) in found.iter().take(limit).enumerate() {
        let actions = vec![
            view.action("Open Session", "open", session.id.as_str()),
            view.action("Copy Session Name", "copy", session.id.as_str()),
            view.action("Refresh", "reload", Value::Null),
            view.action("Open Settings", "settings", Value::Null),
        ];
        let (folder, name) = session.parts();
        listed.push(kit::row(&format!("session-{index}"), name, folder, "HardDrive", &[&session.database], actions));
    }
    if !listed.is_empty() {
        rows.push(ui::section(&kit::plural(found.len(), "Session", "Sessions"), listed));
    } else if state["error"].is_null() && (rows.is_empty() || all.is_empty()) {
        let actions = vec![view.action("Refresh", "reload", Value::Null)];
        let detail = if all.is_empty() { "Save a session in HeidiSQL and it appears here." } else { "No session fits this search." };
        rows.push(if rows.is_empty() {
            kit::nothing("No sessions found", detail, &actions)
        } else {
            kit::row("none", "No sessions found", detail, "MagnifyingGlass", &[], actions)
        });
    }
    view.finish(state, TITLE, kit::list("Search HeidiSQL sessions", rows, found.len() > limit))
}

async fn load(payload: &Value, state: &mut Value) -> CoreResult {
    let (chosen, portable) = (kit::path_setting(payload, "heidiExePath"), kit::switch(payload, "portableMode", false));
    let loaded = kit::blocking(move || {
        let program = system::resolve(&chosen)?;
        let list = system::sessions(&program, portable);
        Ok::<_, String>((program, list))
    });
    let (program, list) = match loaded.await? {
        Ok(found) => found,
        Err(reason) => return Ok(kit::missing(state, TITLE, "HeidiSQL was not found", &reason, &[])),
    };
    state["program"] = json!(program.to_string_lossy());
    state["error"] = json!(list.as_ref().err());
    let mut list = list.unwrap_or_default();
    list.sort_by_cached_key(|s| s.id.to_lowercase());
    state["rows"] = json!(list);
    Ok(draw(payload, state))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:run-command" {
        *state = json!({});
        return load(payload, state).await;
    }
    if op != "extension:invoke-action" {
        let drawn = kit::moved(op, payload, state) && state["rows"].is_array();
        return Ok(if drawn { draw(payload, state) } else { sdk::unchanged() });
    }
    let Some((verb, data)) = ui::route(state, payload) else { return Ok(sdk::unchanged()) };
    match verb.as_str() {
        "settings" => kit::open_settings(ctx).await,
        "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Session name copied").await,
        "open" => {
            let program = PathBuf::from(ui::text(state, "program"));
            kit::start_hidden(ctx, system::open(Path::new(&program), data.as_str()), "HeidiSQL opened").await
        }
        _ => load(payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_shows_its_folder_and_database() {
        let session = Session::new(r"Работа\Старое\Прод 🚀", Some("16"));
        assert_eq!((session.parts(), session.database.as_str()), ((r"Работа\Старое", "Прод 🚀"), "MySQL or MariaDB"));
        assert_eq!((Session::new("x", Some("99")).database.as_str(), Session::new("x", None).parts()), ("", ("", "x")));
        assert_eq!((database("4"), database(" 9 "), database("17"), database("-1")), ("SQL Server", "PostgreSQL", "SQLite", ""));
    }
}
