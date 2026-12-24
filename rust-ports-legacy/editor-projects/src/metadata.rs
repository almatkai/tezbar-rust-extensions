use crate::{label, local_path, plain, text, Editor, Project, MAX_PROJECTS};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

pub fn read(path: &Path, limit: u64) -> Result<Option<String>, String> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Could not read editor metadata".into()),
    };
    if !file.metadata().is_ok_and(|info| info.is_file()) {
        return Err("Editor metadata must be a regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read editor metadata")?;
    if bytes.len() as u64 > limit {
        return Err("Editor metadata exceeds the supported size".into());
    }
    let contents = String::from_utf8(bytes).map_err(|_| "Editor metadata is not UTF-8")?;
    Ok(Some(contents))
}

pub fn json_file(path: &Path) -> Result<Option<Value>, String> {
    read(path, 8 * 1024 * 1024)?
        .map(|raw| {
            serde_json::from_str(raw.trim_start_matches('\u{feff}'))
                .map_err(|_| "Invalid editor JSON metadata".to_owned())
        })
        .transpose()
}

pub fn home() -> Option<PathBuf> {
    let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(dirs::home_dir)
}

pub fn storage_base() -> Result<PathBuf, String> {
    (if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(dirs::config_dir)
    } else {
        home().map(|home| home.join("Library/Application Support"))
    })
    .ok_or_else(|| "Could not locate the editor data directory".into())
}

pub fn local_data() -> Result<PathBuf, String> {
    (if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(dirs::data_local_dir)
    } else {
        home().map(|home| home.join("Library/Application Support"))
    })
    .ok_or_else(|| "Could not locate the editor data directory".into())
}

pub fn selected_app<'a>(prefs: &'a Value, key: &str) -> &'a str {
    prefs[key]
        .as_str()
        .unwrap_or_else(|| text(&prefs[key], "path"))
}

pub fn code_product(app: &str) -> &str {
    let name = app
        .rsplit(['/', '\\'])
        .find(|piece| !piece.is_empty())
        .unwrap_or("");
    let name = name.trim_end_matches(".app").trim_end_matches(".exe");
    match name.to_ascii_lowercase().as_str() {
        "" | "code" | "visual studio code" | "com.microsoft.vscode" => "Code",
        "code - insiders"
        | "visual studio code - insiders"
        | "code-insiders"
        | "com.microsoft.vscodeinsiders" => "Code - Insiders",
        "vscodium" | "com.vscodium" => "VSCodium",
        "cursor" | "com.todesktop.230313mzl4w4u92" => "Cursor",
        _ => name.strip_prefix("Visual Studio ").unwrap_or(name),
    }
}

pub fn vscode(prefs: &Value) -> Result<Vec<Project>, String> {
    let configured = text(prefs, "projectManagerDataPath");
    let path = if configured.is_empty() {
        storage_base()?
            .join(code_product(selected_app(prefs, "vscodeApp")))
            .join("User/globalStorage/alefragnani.project-manager")
    } else {
        let path = PathBuf::from(configured);
        if !path.is_absolute() || !path.exists() {
            return Err("Set Projects Location to the Project Manager data directory".into());
        }
        if path.is_file() {
            path.parent()
                .ok_or("Invalid Projects Location")?
                .to_path_buf()
        } else {
            path
        }
    };
    vscode_at(&path, prefs)
}

fn vscode_at(directory: &Path, prefs: &Value) -> Result<Vec<Project>, String> {
    let mut projects = Vec::new();
    let mut seen = HashSet::new();
    for (index, file) in [
        "projects.json",
        "projects_cache_git.json",
        "projects_cache_any.json",
        "projects_cache_vscode.json",
    ]
    .into_iter()
    .enumerate()
    {
        let Some(data) = json_file(&directory.join(file))? else {
            continue;
        };
        let rows = data
            .as_array()
            .ok_or("Invalid Project Manager project list")?;
        for row in rows {
            let path = text(row, if index == 0 { "rootPath" } else { "fullPath" });
            if !local_path(path) && vscode_uri(path, "vscode", false).is_none() {
                continue;
            }
            if !seen.insert(path.to_owned()) {
                continue;
            }
            let tags: Vec<_> = row["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|tag| plain(tag, 160))
                .take(30)
                .map(str::to_owned)
                .collect();
            if (prefs["hideProjectsWithoutTag"] == true && tags.is_empty())
                || (prefs["hideProjectsNotEnabled"] == true && index == 0 && row["enabled"] != true)
            {
                continue;
            }
            let mut project = Project::new(path, label(text(row, "name"), path), "Projects");
            project.tags = tags;
            projects.push(project);
            if projects.len() >= MAX_PROJECTS {
                break;
            }
        }
        if projects.len() >= MAX_PROJECTS {
            break;
        }
    }
    projects.sort_by_key(|project| project.title.to_lowercase());
    Ok(projects)
}

pub fn vscode_uri(raw: &str, scheme: &str, new_window: bool) -> Option<String> {
    if !plain(raw, 8192) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "vscode-remote" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let authority = url.host_str()?;
    if !authority
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b".-_+%".contains(&b))
        || url.port().is_some()
        || url.path().is_empty()
    {
        return None;
    }
    let mut target = Url::parse(&format!(
        "{scheme}://vscode-remote/{authority}{}",
        url.path()
    ))
    .ok()?;
    if new_window {
        target.query_pairs_mut().append_pair("windowId", "_blank");
    }
    Some(target.into())
}

fn database(path: &Path) -> Result<Connection, String> {
    if !path.is_file() {
        return Err("Open a project in the editor to create its recent-project database".into());
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let database = Connection::open_with_flags(path, flags)
        .map_err(|_| "Could not open the editor project database")?;
    database
        .busy_timeout(Duration::from_millis(500))
        .map_err(|e| e.to_string())?;
    database
        .pragma_update(None, "trusted_schema", false)
        .map_err(|e| e.to_string())?;
    Ok(database)
}

pub fn cursor() -> Result<Vec<Project>, String> {
    cursor_at(&storage_base()?.join("Cursor/User/globalStorage/state.vscdb"))
}

fn cursor_at(path: &Path) -> Result<Vec<Project>, String> {
    let database = database(path)?;
    let saved: Option<Vec<u8>> = database.query_row(
        "SELECT CAST(value AS BLOB) FROM ItemTable WHERE key = 'history.recentlyOpenedPathsList' AND length(value) <= 8388608",
        [],
        |row| row.get(0),
    ).optional().map_err(|_| "Could not load Cursor recent projects")?;
    let Some(saved) = saved else {
        return Ok(Vec::new());
    };
    let data: Value =
        serde_json::from_slice(&saved).map_err(|_| "Invalid Cursor recent project metadata")?;
    let mut seen = HashSet::new();
    Ok(data["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_PROJECTS)
        .filter_map(|item| {
            let (entry, kind) = [
                (text(&item["workspace"], "configPath"), "Workspaces"),
                (text(item, "folderUri"), "Folders"),
                (text(item, "fileUri"), "Files"),
            ]
            .into_iter()
            .find(|(entry, _)| !entry.is_empty())?;
            let url = Url::parse(entry).ok()?;
            let (path, kind, remote) = match url.scheme() {
                "file" => (
                    url.to_file_path()
                        .ok()?
                        .into_os_string()
                        .into_string()
                        .ok()?,
                    kind,
                    false,
                ),
                "vscode-remote" => (
                    entry.into(),
                    if kind == "Workspaces" {
                        "Remote Workspaces"
                    } else {
                        "Remote Folders"
                    },
                    true,
                ),
                _ => return None,
            };
            if (remote && vscode_uri(&path, "cursor", false).is_none())
                || (!remote && !local_path(&path))
                || !seen.insert(path.clone())
            {
                return None;
            }
            let title_path = if remote {
                percent_encoding::percent_decode_str(url.path())
                    .decode_utf8_lossy()
                    .into_owned()
            } else {
                path.clone()
            };
            Some(Project::new(&path, label("", &title_path), kind))
        })
        .collect())
}

pub fn build(prefs: &Value) -> &'static str {
    match text(prefs, "build") {
        "Zed Preview" => "Zed Preview",
        "Zed Dev" => "Zed Dev",
        _ => "Zed",
    }
}

pub fn zed(prefs: &Value) -> Result<Vec<Project>, String> {
    let channel = match build(prefs) {
        "Zed Preview" => "0-preview",
        "Zed Dev" => "0-dev",
        _ => "0-stable",
    };
    zed_at(&local_data()?.join("Zed/db").join(channel).join("db.sqlite"))
}

fn zed_at(path: &Path) -> Result<Vec<Project>, String> {
    let db = database(path)?;
    let version: Option<i64> = db
        .query_row(
            "SELECT MAX(step) FROM migrations WHERE domain = 'WorkspaceDb'",
            [],
            |row| row.get(0),
        )
        .map_err(|_| "Could not determine the Zed workspace schema")?;
    if version.unwrap_or_default() < 34 {
        return Err(
            "Update Zed and open a project to migrate the workspace database to schema 34 or later"
                .into(),
        );
    }
    let mut statement = db.prepare(
        "SELECT paths, paths_order, remote_connection_id, host, user, port, kind, distro         FROM workspaces LEFT JOIN remote_connections ON remote_connection_id = remote_connections.id         WHERE paths IS NOT NULL AND paths != '' AND length(paths) <= 65536         ORDER BY timestamp DESC LIMIT ?1",
    ).map_err(|_| "Unsupported Zed workspace schema")?;
    let results = statement
        .query_map([MAX_PROJECTS], |row| {
            let paths: String = row.get(0)?;
            let order: Option<String> = row.get(1)?;
            let remote: Option<i64> = row.get(2)?;
            let host: Option<String> = row.get(3)?;
            let user: Option<String> = row.get(4)?;
            let port: Option<u16> = row.get(5)?;
            let kind: Option<String> = row.get(6)?;
            let distro: Option<String> = row.get(7)?;
            Ok((paths, order, remote, host, user, port, kind, distro))
        })
        .map_err(|_| "Could not load Zed workspaces")?;
    let mut projects = Vec::new();
    let mut seen = HashSet::new();
    for record in results.flatten() {
        let (raw, order, remote, host, user, port, kind, distro) = record;
        let paths = ordered_paths(&raw, order.as_deref());
        let Some(primary) = paths.first() else {
            continue;
        };
        let usable_path = |path: &String| path.starts_with('/') && plain(path, 8192);
        let mut project = Project::new(
            primary,
            paths
                .iter()
                .map(|path| label("", path))
                .collect::<Vec<_>>()
                .join(", "),
            "Local",
        );
        if remote.is_none() {
            if !paths
                .iter()
                .all(|path| local_path(path) && Path::new(path).exists())
            {
                continue;
            }
            project.paths = paths;
        } else if kind.as_deref() == Some("wsl") && cfg!(windows) && paths.iter().all(usable_path) {
            let Some(distro) = distro.filter(|name| remote_label(name)) else {
                continue;
            };
            if user.as_ref().is_some_and(|name| !remote_label(name)) {
                continue;
            }
            project.group = "WSL".into();
            project.path = format!("wsl://{distro}{primary}");
            project.extra = user.map_or_else(|| distro.clone(), |name| format!("{name}@{distro}"));
            project.paths = paths;
        } else if kind
            .as_deref()
            .is_none_or(|kind| kind.is_empty() || kind == "ssh")
            && paths.iter().all(usable_path)
        {
            let Some(host) = host else { continue };
            let Some(addresses) = paths
                .iter()
                .map(|path| ssh(&host, user.as_deref(), port, path))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            project.path = addresses[0].clone();
            project.paths = addresses;
            project.group = "SSH".into();
        } else {
            continue;
        }
        project.key = format!("{}\n{}", project.path, project.paths.join("\n"));
        if seen.insert(project.key.clone()) {
            projects.push(project);
        }
    }
    Ok(projects)
}

fn ordered_paths(raw: &str, order: Option<&str>) -> Vec<String> {
    let paths: Vec<_> = raw.split('\n').filter(|p| !p.is_empty()).take(64).collect();
    let mut seen = HashSet::new();
    order
        .into_iter()
        .flat_map(|order| order.split(','))
        .filter_map(|i| i.trim().parse::<usize>().ok())
        .chain(0..paths.len())
        .filter_map(|i| paths.get(i).filter(|_| seen.insert(i)))
        .map(|path| (*path).to_owned())
        .collect()
}

fn remote_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() < 256
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn ssh(host: &str, user: Option<&str>, port: Option<u16>, path: &str) -> Option<String> {
    let mut address = Url::parse("ssh://placeholder/").ok()?;
    let ip = host.parse::<std::net::Ipv6Addr>().ok();
    if !remote_label(host) && ip.is_none() {
        return None;
    }
    let name = ip.map_or_else(|| host.to_owned(), |ip| format!("[{ip}]"));
    address.set_host(Some(&name)).ok()?;
    if let Some(user) = user {
        if !remote_label(user) {
            return None;
        }
        address.set_username(user).ok()?;
    }
    address.set_port(port).ok()?;
    address.set_path(path);
    Some(address.into())
}

pub fn projects(editor: Editor, prefs: &Value) -> Result<Vec<Project>, String> {
    match editor {
        Editor::VsCode => vscode(prefs),
        Editor::Cursor => cursor(),
        Editor::Zed => zed(prefs),
        Editor::JetBrains => crate::jetbrains::recent(prefs),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn project_manager_merges_saved_and_discovered_records_and_filters_preferences() {
        let root = tempfile::tempdir().unwrap();
        let ab = root.path().join("Tagged");
        let cd = root.path().join("Discovered");
        fs::write(root.path().join("projects.json"), json!([
            {"rootPath":ab,"name":"Tagged","enabled":true,"tags":["CLI","Rust"]},
            {"rootPath":root.path().join("Disabled"),"name":"Disabled","enabled":false,"tags":["Rust"]}
        ]).to_string()).unwrap();
        fs::write(
            root.path().join("projects_cache_git.json"),
            json!([
                {"fullPath":ab,"name":"Duplicate"},
                {"fullPath":cd,"name":"Discovered"}
            ])
            .to_string(),
        )
        .unwrap();
        let projects = vscode_at(root.path(), &json!({"hideProjectsNotEnabled":true})).unwrap();
        assert_eq!(
            projects
                .iter()
                .map(|row| row.title.as_str())
                .collect::<Vec<_>>(),
            ["Discovered", "Tagged"]
        );
        assert_eq!(projects[1].tags, ["CLI", "Rust"]);
        let projects = vscode_at(root.path(), &json!({"hideProjectsWithoutTag":true})).unwrap();
        assert_eq!(projects.len(), 2);
    }

    #[test]
    fn cursor_queries_only_the_recent_key_and_rejects_arbitrary_schemes() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("cursor.db");
        let project = root.path().join("P #a");
        let file = Url::from_file_path(&project).unwrap();
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value TEXT);")
            .unwrap();
        conn.execute(
            "INSERT INTO ItemTable VALUES (?1, ?2)",
            ["unrelated.fixture.key", "invalid JSON"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ItemTable VALUES (?1, ?2)",
            [
                "history.recentlyOpenedPathsList",
                &json!({"entries":[
                    {"folderUri":file.as_str()}, {"folderUri":file.as_str()},
                    {"folderUri":"vscode-remote://ssh-remote+editor/srv/project"},
                    {"fileUri":"https://example.invalid/other"}
                ]})
                .to_string(),
            ],
        )
        .unwrap();
        let rows = cursor_at(&db).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].path, project.to_str().unwrap());
        assert_eq!(rows[1].group, "Remote Folders");
        assert_eq!(
            vscode_uri(&rows[1].path, "cursor", true).as_deref(),
            Some("cursor://vscode-remote/ssh-remote+editor/srv/project?windowId=_blank")
        );
    }

    #[test]
    fn zed_loads_ordered_workspace_paths_and_encodes_ssh_links() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("zed.db");
        let left = root.path().join("Left");
        let right = root.path().join("Right");
        fs::create_dir(&left).unwrap();
        fs::create_dir(&right).unwrap();
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE migrations (domain,step);
            INSERT INTO migrations VALUES ('WorkspaceDb',34);
            CREATE TABLE workspaces(paths,paths_order,remote_connection_id,timestamp);
            CREATE TABLE remote_connections(id,host,user,port,kind,distro);
            INSERT INTO remote_connections VALUES (1,'example.invalid','alice',2222,'ssh',NULL);
            INSERT INTO workspaces VALUES ('/srv/a b#c', NULL,1,1);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO workspaces VALUES (?1,'1,0',NULL,2)",
            [format!("{}\n{}", left.display(), right.display())],
        )
        .unwrap();
        let rows = zed_at(&db).unwrap();
        assert_eq!(
            rows[0].paths,
            [right.display().to_string(), left.display().to_string()]
        );
        assert_eq!(
            rows[1].path,
            "ssh://alice@example.invalid:2222/srv/a%20b%23c"
        );
    }
}
