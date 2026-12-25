//! Folders on this computer that belong to a Netlify site. Nothing is asked from Netlify.
use super::api::{segment, APP};
use crate::kit::{self, array, tag, text, After, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;

const DEPTH: usize = 4;
const LIMIT: Duration = Duration::from_secs(20);
/// Editors that open a folder as a project.
const EDITORS: [&str; 9] = ["Visual Studio Code", "Cursor", "Windsurf", "Zed", "VSCodium", "Sublime Text", "WebStorm", "PhpStorm", "Nova"];

/// The folders named in the setting. A colon separates them, also on Windows, unless it belongs to a drive.
fn split_paths(raw: &str) -> Vec<String> {
    let mut all = vec![String::new()];
    let chars: Vec<char> = raw.chars().collect();
    for (index, &c) in chars.iter().enumerate() {
        let current = all.last().map_or("", String::as_str).trim();
        let drive = current.chars().count() == 1 && current.chars().all(|c| c.is_ascii_alphabetic()) && matches!(chars.get(index + 1), None | Some('\\' | '/'));
        if (c == ':' && !(cfg!(windows) && drive)) || (c == ';' && cfg!(windows)) {
            all.push(String::new());
        } else if let Some(last) = all.last_mut() {
            last.push(c);
        }
    }
    all.into_iter().map(|path| path.trim().to_owned()).filter(|path| !path.is_empty()).collect()
}

fn expand(raw: &str, home: &Path) -> PathBuf {
    match raw.strip_prefix('~') {
        Some("") => home.into(),
        Some(rest) if rest.starts_with(['/', '\\']) => home.join(rest.trim_start_matches(['/', '\\'])),
        _ => raw.into(),
    }
}

/// Collects the folders with a `.netlify` folder in them. Answers false when the time ran out.
fn walk(dir: &Path, level: usize, until: Instant, found: &mut BTreeSet<PathBuf>) -> bool {
    if Instant::now() > until {
        return false;
    }
    // A folder that may not be read is skipped, like in a file search.
    let Ok(entries) = std::fs::read_dir(dir) else { return true };
    let mut below = vec![];
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == ".netlify" {
            found.insert(dir.into());
        }
        if level < DEPTH && !name.starts_with('.') && name != "node_modules" && std::fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir()) {
            below.push(entry.path());
        }
    }
    below.iter().all(|dir| walk(dir, level + 1, until, found))
}

/// A small text file. Anything bigger is not what is looked for.
fn small(path: &Path) -> Option<String> {
    if std::fs::metadata(path).ok()?.len() > 1024 * 1024 {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn git_config(root: &Path) -> Option<String> {
    let dot = root.join(".git");
    // A worktree or submodule has a file here that points to the real folder.
    let folder = match small(&dot).as_deref().and_then(|text| text.lines().find_map(|line| line.strip_prefix("gitdir:"))) {
        Some(place) => root.join(place.trim()),
        None => dot,
    };
    let shared = small(&folder.join("commondir")).map(|place| folder.join(place.trim())).unwrap_or(folder);
    small(&shared.join("config"))
}

/// The web page of a remote. Names and passwords in the address are left out.
fn web_page(remote: &str) -> Option<String> {
    let remote = remote.trim().trim_matches('"');
    let (host, path) = match remote.split_once("://") {
        Some(("http" | "https" | "ssh" | "git" | "git+ssh", rest)) => {
            let (place, path) = rest.split_once('/')?;
            let place = place.rsplit('@').next()?;
            (place.split(':').next()?, path)
        }
        Some(_) => return None,
        None => {
            let (place, path) = remote.split_once(':')?;
            (place.rsplit('@').next()?, path)
        }
    };
    let path = path.split(['?', '#']).next()?.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let parts: Vec<String> = path.split('/').map(segment).collect();
    let good = host.contains('.') && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')) && parts.len() > 1 && !parts.iter().any(|part| part == "_");
    good.then(|| format!("https://{host}/{}", parts.join("/")))
}

fn remotes(config: &str) -> Vec<String> {
    let mut inside = false;
    let mut all = vec![];
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line.starts_with("[remote ");
        } else if let Some(page) = line.split_once('=').filter(|(key, _)| inside && key.trim() == "url").and_then(|(_, value)| web_page(value)) {
            if !all.contains(&page) {
                all.push(page);
            }
        }
    }
    all
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned())
}

/// Shortens the home folder to `~`.
fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => Path::new("~").join(rest).display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

fn describe(dir: &Path, home: &Path) -> Value {
    let root = dir.ancestors().find(|folder| folder.join(".git").exists());
    let state: Value = small(&dir.join(".netlify").join("state.json")).and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
    let changed = std::fs::metadata(dir).and_then(|meta| meta.modified()).ok().and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |at| at.as_secs());
    let inner = root.and_then(|root| dir.strip_prefix(root).ok()).map(|inner| inner.display().to_string()).filter(|inner| !inner.is_empty());
    json!({
        "path": dir.display().to_string(), "name": file_name(root.unwrap_or(dir)), "site": text(&state, "siteId"), "changed": changed,
        "place": inner.unwrap_or_else(|| dir.parent().map(|parent| tilde(parent, home)).unwrap_or_default()),
        "remotes": root.and_then(git_config).map(|config| remotes(&config)).unwrap_or_default(),
    })
}

fn scan(setting: &str, home: &Path) -> Value {
    let (mut missing, mut found, mut whole) = (vec![], BTreeSet::new(), true);
    let until = Instant::now() + LIMIT;
    for raw in split_paths(setting) {
        let root = expand(&raw, home);
        if root.is_absolute() && root.is_dir() {
            whole &= walk(&root, 0, until, &mut found);
        } else {
            missing.push(raw);
        }
    }
    let mut rows: Vec<Value> = found.iter().map(|dir| describe(dir, home)).collect();
    // Linked folders first, then the ones changed last.
    rows.sort_by_key(|row| (text(row, "site").is_empty(), std::cmp::Reverse(row["changed"].as_u64())));
    json!({"rows": rows, "missing": missing, "whole": whole})
}

async fn find_editor(ctx: &ExtensionContext) -> Value {
    // Without the list of apps the folder still opens in the file manager.
    let apps = ctx.host("host.apps.list", json!({})).await.unwrap_or_default();
    EDITORS.iter().find_map(|name| array(&apps).iter().find(|app| app["name"] == *name && !text(app, "path").is_empty())).map(|app| json!({"name": app["name"], "path": app["path"]})).unwrap_or_default()
}

pub async fn load(ctx: &ExtensionContext, setting: &str, screen: &mut Value) -> Result<(), Fault> {
    if split_paths(setting).is_empty() {
        return Err(Fault { settings: true, ..Fault::titled("Choose Where to Look", "Enter the folder with your projects as “Scan path” in the settings of this command, for example ~/Projects.") });
    }
    let home = dirs::home_dir().ok_or("Your home folder could not be found")?;
    let setting = setting.to_owned();
    let result = tokio::task::spawn_blocking(move || scan(&setting, &home)).await.map_err(|error| error.to_string())?;
    screen["editor"] = find_editor(ctx).await;
    for (key, value) in result.as_object().into_iter().flatten() {
        screen[key.as_str()] = value.clone();
    }
    Ok(())
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let editor = &screen["editor"];
    let mut notes = vec![];
    for path in kit::strings(&screen["missing"]) {
        let ids = vec![view.action("Open Settings", "settings", Value::Null), kit::refresh(view)];
        notes.push(Row { id: &format!("missing-{path}"), title: "Folder Not Found", subtitle: &path, icon: kit::icon("warning", "orange"), actions: ids, ..Row::default() }.build());
    }
    if screen["whole"] == false {
        notes.push(Row { id: "cut", title: "The Search Took Too Long", subtitle: "Some folders were not looked at. Choose smaller ones in the settings.", icon: kit::icon("clock", "orange"), actions: vec![view.action("Open Settings", "settings", Value::Null)], ..Row::default() }.build());
    }
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |row| format!("{}\n{}", text(row, "name"), text(row, "path")));
    let rows: Vec<(String, Value)> = rows
        .into_iter()
        .map(|row| {
            let (path, site) = (text(row, "path"), text(row, "site"));
            let mut ids = vec![];
            if !text(editor, "path").is_empty() {
                ids.push(view.action(&format!("Open in {}", text(editor, "name")), "open-in", json!({"path": path, "app": editor["path"]})));
            }
            ids.push(view.action("Open Folder", "open-folder", path));
            ids.push(view.action("Show in Folder", "reveal", path));
            if !site.is_empty() {
                ids.push(view.action("Open in Netlify", "open", format!("{APP}/site-redirect/{}", segment(site))));
            }
            for page in kit::strings(&row["remotes"]) {
                let host = page.trim_start_matches("https://").split('/').next().unwrap_or_default().to_owned();
                ids.push(view.action(&format!("Open Repository on {host}"), "open", page));
            }
            ids.push(kit::copy(view, "Copy Path", path, "Copied the path"));
            ids.push(kit::refresh(view));
            let changed = row["changed"].as_i64().and_then(|at| chrono::DateTime::from_timestamp(at, 0)).map(|at| kit::moment(&at.to_rfc3339(), kit::DAY)).unwrap_or_default();
            let accessories = vec![kit::note(changed), tag(if site.is_empty() { "Not Linked" } else { "" }, "secondarytext")];
            let heading = if site.is_empty() { "Not Linked" } else { "Linked" };
            (heading.to_owned(), Row { id: path, title: text(row, "name"), subtitle: text(row, "place"), icon: kit::icon("folder", "blue"), accessories, actions: ids }.build())
        })
        .collect();
    let mut children = if notes.is_empty() { vec![] } else { vec![ui::section("Search Folders", notes)] };
    if rows.is_empty() && children.is_empty() {
        let ids = vec![kit::refresh(view), view.action("Open Settings", "settings", Value::Null)];
        children.push(kit::nothing(screen, "No Local Sites", "No folder here has been used with Netlify. Run “netlify link” in a project to connect it to a site.", &ids));
    }
    children.extend(kit::sections(rows));
    Page::new("Local Sites", kit::searchable(screen, "Search local sites", hidden, children))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value) -> Result<After, Fault> {
    let path = data.as_str().unwrap_or(text(data, "path"));
    if !Path::new(path).is_dir() {
        return Err(Fault::titled("Folder Not Found", "It was moved or deleted. Refresh the list."));
    }
    let reply = match verb {
        "open-in" => ctx.host("host.shell.openWithApp", json!({"path": path, "appPath": data["app"]})).await?,
        "reveal" => ctx.host("host.shell.reveal", json!({"path": path})).await?,
        _ => sdk::open(ctx, path).await?,
    };
    ui::checked(reply, "Tezbar could not open the folder")?;
    Ok(After::Stay)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_names_several_folders() {
        assert_eq!(split_paths(" ~/a : /b c/д ::"), ["~/a", "/b c/д"]);
        assert!(split_paths(" : ").is_empty());
        #[cfg(windows)]
        assert_eq!(split_paths("C:\\a:D:/b;c:\\"), ["C:\\a", "D:/b", "c:\\"]);
        let home = Path::new("/home/u");
        assert_eq!((expand("~", home), expand("~/x", home), expand("~x", home)), (home.into(), home.join("x"), "~x".into()));
        assert_eq!((tilde(home, home), tilde(Path::new("/other"), home)), ("~".into(), "/other".into()));
    }

    #[test]
    fn remotes_become_web_pages_without_passwords() {
        let of = |remote: &str| web_page(remote).unwrap_or_default();
        for remote in ["git@github.com:me/site.git", "https://user:t0ken@github.com/me/site.git", "ssh://git@github.com:22/me/site", "https://github.com/me/site/"] {
            assert_eq!(of(remote), "https://github.com/me/site", "{remote}");
        }
        assert_eq!(of("git@gitlab.com:group/sub/site.git"), "https://gitlab.com/group/sub/site");
        for remote in ["", "work:me/site", "/local/path", "file:///a/b", "C:\\repo", "https://github.com/", "https://github.com/me/.."] {
            assert_eq!(of(remote), "", "{remote}");
        }
        assert_eq!(remotes("[core]\n\turl = https://a.example/x/y\n[remote \"origin\"]\n\turl = git@github.com:a/b.git\n\tfetch = +x\n[remote \"two\"]\nurl=https://github.com/a/b\n"), ["https://github.com/a/b"]);
    }

    #[test]
    fn linked_folders_are_found_down_to_a_depth() {
        let base = tempfile::tempdir().unwrap();
        let make = |path: &str| std::fs::create_dir_all(base.path().join(path)).unwrap();
        for path in ["repo/.git", "repo/apps/сайт/.netlify", "plain/.netlify", "node_modules/x/.netlify", ".hidden/.netlify", "1/2/3/4/.netlify", "1/2/3/4/5/.netlify"] {
            make(path);
        }
        std::fs::write(base.path().join("repo/apps/сайт/.netlify/state.json"), "{\"siteId\":\"abc\"}").unwrap();
        std::fs::write(base.path().join("plain/.netlify/state.json"), "not json").unwrap();
        std::fs::write(base.path().join("repo/.git/config"), "[remote \"origin\"]\nurl = git@github.com:a/b.git").unwrap();
        let mut found = BTreeSet::new();
        assert!(walk(base.path(), 0, Instant::now() + LIMIT, &mut found));
        let mut names: Vec<String> = found.iter().map(|dir| file_name(dir)).collect();
        names.sort();
        assert_eq!(names, ["4", "plain", "сайт"]);
        let site = describe(&base.path().join("repo/apps/сайт"), base.path());
        assert_eq!((&site["name"], &site["site"], &site["remotes"]), (&json!("repo"), &json!("abc"), &json!(["https://github.com/a/b"])));
        assert_eq!(describe(&base.path().join("plain"), base.path())["site"], "");
        assert!(!walk(base.path(), 0, Instant::now() - Duration::from_millis(1), &mut found));
    }
}
