use crate::{text, web_url, Browser, Channel};
use rusqlite::{params_from_iter, Connection, OpenFlags};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

const MAX_JSON: u64 = 32 * 1024 * 1024;
const MAX_DATABASE: u64 = 256 * 1024 * 1024;
const MAX_BOOKMARKS: usize = 40_000;
const MAX_FOLDER_LINKS: usize = 128;

#[derive(Clone, Deserialize, Serialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
}

#[derive(Default, Deserialize)]
struct LocalState {
    #[serde(default)]
    profile: ProfileCache,
}

#[derive(Default, Deserialize)]
struct ProfileCache {
    #[serde(default)]
    info_cache: BTreeMap<String, ProfileName>,
}

#[derive(Deserialize)]
struct ProfileName {
    #[serde(default)]
    name: String,
}

#[derive(Default)]
pub struct Record {
    pub title: String,
    pub url: String,
    pub subtitle: String,
    pub folder_urls: Vec<String>,
    pub workspace_id: String,
}

pub fn component(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 240
        && name != "."
        && name != ".."
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '<', '>', '|', '?', '*', '"'])
        && !name.chars().any(char::is_control)
        && !name
            .to_ascii_uppercase()
            .split('.')
            .next()
            .is_some_and(|base| {
                matches!(base, "CON" | "PRN" | "AUX" | "NUL")
                    || (base.len() == 4
                        && (base.starts_with("COM") || base.starts_with("LPT"))
                        && base.as_bytes()[3].is_ascii_digit())
            })
}

fn selected_directory(value: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(value.trim());
    if path.is_absolute() && path.is_dir() {
        Ok(path)
    } else {
        Err("Set an existing absolute profile directory in extension settings".into())
    }
}

// Scope fixed-name reads to the browser directory. Profile and data entries below
// that root cannot redirect reads through symlinks or Windows junctions.
fn direct(path: &Path, directory: bool) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Profile path is a reparse point",
            ));
        }
    }
    if (directory && metadata.is_dir()) || (!directory && metadata.is_file()) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Unexpected profile entry type",
        ))
    }
}

pub fn root(browser: Browser, channel: &Channel, prefs: &Value) -> Result<PathBuf, String> {
    if browser == Browser::Firefox && !text(prefs, "profileDirectory").trim().is_empty() {
        return selected_directory(text(prefs, "profileDirectory"));
    }
    if (browser == Browser::Edge || (browser == Browser::Brave && cfg!(windows)))
        && !text(prefs, "userDataPath").trim().is_empty()
    {
        return selected_directory(text(prefs, "userDataPath"));
    }
    if cfg!(windows) {
        if browser == Browser::Firefox {
            return Ok(dirs::config_dir()
                .ok_or("Windows Roaming AppData directory is unavailable")?
                .join("Mozilla/Firefox/Profiles"));
        }
        return Ok(dirs::data_local_dir()
            .ok_or("Windows Local AppData directory is unavailable")?
            .join(channel.windows_root)
            .join("User Data"));
    }
    let root = dirs::home_dir()
        .ok_or("Home directory is unavailable")?
        .join("Library/Application Support");
    Ok(match browser {
        Browser::Firefox => root.join("Firefox/Profiles"),
        Browser::Edge => root.join(channel.name),
        Browser::Brave => root.join(channel.windows_root),
    })
}

pub fn firefox_directory(root: &Path, channel: &Channel, prefs: &Value) -> Result<PathBuf, String> {
    let selected = text(prefs, "profileDirectory");
    if !selected.trim().is_empty() {
        return selected_directory(selected);
    }
    let mut candidates: Vec<String> = fs::read_dir(root)
        .map_err(|_| "Firefox profile directory is unavailable")?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            (component(&name)
                && direct(&entry.path(), true).is_ok()
                && direct(&entry.path().join("places.sqlite"), false).is_ok())
            .then_some(name)
        })
        .collect();
    candidates.sort();
    let requested = text(prefs, "profileDirectorySuffix").trim();
    let suffix = if requested.is_empty() || requested == "default-release" {
        channel.firefox_suffix
    } else {
        requested.trim_start_matches('.')
    };
    [
        suffix,
        if suffix == "default-release" {
            "default"
        } else {
            suffix
        },
    ]
    .into_iter()
    .filter(|suffix| !suffix.is_empty())
    .find_map(|suffix| {
        candidates.iter().find(|name| {
            name.rsplit_once('.').is_some_and(|(_, end)| end == suffix)
                || name.ends_with(&format!(".{suffix}"))
        })
    })
    .map(|name| root.join(name))
    .ok_or_else(|| {
        format!("No Firefox profile matches {suffix}. Set Firefox Profile Directory to choose one.")
    })
}

fn limited_file(path: &Path, limit: u64) -> io::Result<File> {
    direct(path, false)?;
    let file = File::open(path)?;
    if file.metadata()?.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Browser data file exceeds size limit",
        ));
    }
    Ok(file)
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, String> {
    let mut bytes = Vec::new();
    limited_file(path, MAX_JSON)
        .and_then(|file| file.take(MAX_JSON + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_JSON {
        return Err("Browser data file exceeds size limit".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "Browser data has an unexpected JSON format".into())
}

pub fn profiles(root: &Path) -> Result<Vec<Profile>, String> {
    let mut result = Vec::new();
    let local_state = root.join("Local State");
    if local_state.exists() {
        let state: LocalState = read_json(&local_state)?;
        result.extend(
            state
                .profile
                .info_cache
                .into_iter()
                .filter(|(id, _)| component(id) && direct(&root.join(id), true).is_ok())
                .take(64)
                .map(|(id, data)| Profile {
                    name: if data.name.is_empty() {
                        id.clone()
                    } else {
                        data.name.chars().take(160).collect()
                    },
                    id,
                }),
        );
    }
    if result.is_empty() {
        result.push(Profile {
            id: "Default".into(),
            name: "Default".into(),
        });
    }
    Ok(result)
}

fn snapshot_query<T>(
    path: &Path,
    read: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> Result<T, String> {
    // Follow the read-only snapshot pattern used by the wave 5 Browser Bookmarks
    // Firefox parser. Copy the documented database and its own WAL, never SHM or journals.
    let snapshot = tempfile::tempdir().map_err(|error| error.to_string())?;
    let db = snapshot.path().join("browser.sqlite");
    let wal = path.with_file_name(format!(
        "{}-wal",
        path.file_name().unwrap().to_string_lossy()
    ));
    let copy = |source: &Path, target: &Path| -> io::Result<()> {
        let mut file = limited_file(source, MAX_DATABASE)?.take(MAX_DATABASE + 1);
        if io::copy(&mut file, &mut File::create(target)?)? > MAX_DATABASE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Browser database exceeds size limit",
            ));
        }
        Ok(())
    };
    copy(path, &db).map_err(|error| error.to_string())?;
    match copy(&wal, &snapshot.path().join("browser.sqlite-wal")) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    let connection = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "Could not read browser database")?;
    connection
        .execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")
        .map_err(|_| "Could not configure read-only browser database")?;
    read(&connection).map_err(|_| "Could not query browser database. Refresh or try again after the browser finishes writing.".into())
}

pub fn matches(query: &str, fields: &[&str]) -> bool {
    let fields: Vec<_> = fields.iter().map(|field| field.to_lowercase()).collect();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|term| fields.iter().any(|field| field.contains(term)))
}

fn page(title: &str, url: &str, subtitle: &str) -> Option<Record> {
    let url = web_url(url)?;
    Some(Record {
        title: if title.trim().is_empty() {
            url.chars().take(256).collect()
        } else {
            title.chars().take(512).collect()
        },
        url,
        subtitle: subtitle.chars().take(512).collect(),
        ..Record::default()
    })
}

pub fn records(
    browser: Browser,
    dir: &Path,
    command: &str,
    query: &str,
) -> Result<Vec<Record>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    direct(dir, true).map_err(|error| error.to_string())?;
    let (path, select, order, limit) = match (browser, command) {
        (Browser::Firefox, "search-bookmarks") => (
            dir.join("places.sqlite"),
            "SELECT coalesce(b.title,p.title,''), p.url, datetime(b.dateAdded/1000000,'unixepoch','localtime'), b.dateAdded
             FROM moz_bookmarks b JOIN moz_places p ON b.fk=p.id
             WHERE b.type=1 AND b.parent NOT IN
             (SELECT t.id FROM moz_bookmarks t JOIN moz_bookmarks root ON t.parent=root.id WHERE root.guid='tags________')",
            "stamp", 100,
        ),
        (Browser::Firefox, _) => (
            dir.join("places.sqlite"),
            "SELECT coalesce(title,''), url, datetime(last_visit_date/1000000,'unixepoch','localtime'), last_visit_date
             FROM moz_places WHERE last_visit_date IS NOT NULL AND hidden=0",
            "stamp", 30,
        ),
        (_, "search-bookmarks" | "search-bookmark-folders") => {
            let path = dir.join("Bookmarks");
            if !path.exists() { return Ok(Vec::new()); }
            let data = read_json(&path)?;
            return Ok(chromium_bookmarks(&data, command == "search-bookmark-folders", query));
        }
        (_, "search-workspace") => {
            let folder = dir.join("Workspaces");
            if !folder.exists() { return Ok(Vec::new()); }
            direct(&folder, true).map_err(|error| error.to_string())?;
            let path = folder.join("WorkspacesCache");
            if !path.exists() { return Ok(Vec::new()); }
            return Ok(workspaces(&read_json(&path)?, query));
        }
        (_, "search-collections") => {
            let folder = dir.join("Collections");
            if !folder.exists() { return Ok(Vec::new()); }
            direct(&folder, true).map_err(|error| error.to_string())?;
            (folder.join("collectionsSQLite"),
             "SELECT coalesce(title,''), source, '', date_modified FROM items", "stamp", 30)
        }
        _ => (dir.join("History"),
            "SELECT coalesce(title,''), url, datetime(last_visit_time/1000000-11644473600,'unixepoch','localtime'), last_visit_time FROM urls",
            "stamp", if browser == Browser::Brave { 100 } else { 30 }),
    };
    if !path.exists() {
        return Ok(Vec::new());
    }
    let collections = command == "search-collections";
    // Only fixed query fragments form SQL. Bind literal search terms.
    let terms: Vec<_> = query.split_whitespace().take(32).collect();
    let clause = if collections {
        " AND instr(lower(title),lower(?))>0"
    } else {
        " AND (instr(lower(title),lower(?))>0 OR instr(lower(url),lower(?))>0)"
    };
    let bindings = terms
        .iter()
        .flat_map(|term| std::iter::repeat_n(*term, if collections { 1 } else { 2 }));
    let sql = format!(
        "WITH entries(title,url,visited,stamp) AS ({select})
         SELECT title,url,visited,stamp FROM entries WHERE url IS NOT NULL{} ORDER BY {order} DESC LIMIT {limit}",
        clause.repeat(terms.len())
    );
    snapshot_query(&path, |db| {
        let mut statement = db.prepare(&sql)?;
        let mut rows = statement.query(params_from_iter(bindings))?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            let title: String = row.get(0)?;
            let raw: String = row.get(1)?;
            let visited: Option<String> = row.get(2)?;
            let source =
                collections.then(|| serde_json::from_str::<Value>(&raw).unwrap_or_default());
            let url = source
                .as_ref()
                .map_or(raw.as_str(), |value| text(value, "url"));
            if let Some(item) = page(&title, url, visited.as_deref().unwrap_or("")) {
                items.push(item);
            }
        }
        Ok(items)
    })
}

fn chromium_bookmarks(data: &Value, folders: bool, query: &str) -> Vec<Record> {
    let mut items = Vec::new();
    fn visit(
        entry: &Value,
        folders: bool,
        query: &str,
        parents: &mut Vec<String>,
        items: &mut Vec<Record>,
    ) {
        if parents.len() >= 64 || items.len() >= MAX_BOOKMARKS {
            return;
        }
        let name = text(entry, "name");
        if entry["type"] == "url" && !folders {
            let link = text(entry, "url");
            if matches(query, &[name, link]) {
                if let Some(item) = page(name, link, &parents.join(" › ")) {
                    items.push(item);
                }
            }
        } else if let Some(children) = entry["children"].as_array() {
            parents.push(name.chars().take(128).collect());
            if folders && matches(query, &[name, &parents.join(" › ")]) {
                let mut links = children
                    .iter()
                    .filter(|child| child["type"] == "url")
                    .filter_map(|child| web_url(text(child, "url")))
                    .take(MAX_FOLDER_LINKS + 1)
                    .collect::<Vec<_>>();
                if links.len() >= 2 {
                    let count = if links.len() > MAX_FOLDER_LINKS {
                        links.truncate(MAX_FOLDER_LINKS);
                        format!("First {MAX_FOLDER_LINKS} links")
                    } else {
                        format!("{} links", links.len())
                    };
                    items.push(Record {
                        title: name.chars().take(512).collect(),
                        subtitle: count,
                        folder_urls: links,
                        ..Record::default()
                    });
                }
            }
            for child in children {
                visit(child, folders, query, parents, items);
            }
            parents.pop();
        }
    }
    if let Some(roots) = data["roots"].as_object() {
        for root in roots.values() {
            visit(root, folders, query, &mut Vec::new(), &mut items);
        }
    }
    items
}

fn workspaces(data: &Value, query: &str) -> Vec<Record> {
    data["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let id = text(item, "id");
            let name = text(item, "name");
            if !component(id) || !matches(query, &[name]) {
                return None;
            }
            Some(Record {
                title: name.chars().take(512).collect(),
                url: web_url(text(item, "connectionUrl")).unwrap_or_default(),
                workspace_id: id.into(),
                ..Record::default()
            })
        })
        .take(250)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn edge_collections_and_workspaces_use_pinned_file_shapes() {
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path();
        fs::create_dir(root.join("Collections")).unwrap();
        let db = Connection::open(root.join("Collections/collectionsSQLite")).unwrap();
        db.execute_batch("CREATE TABLE items(title, source, date_modified);")
            .unwrap();
        for (title, url, date) in [
            ("Fixture Collection", "https://collection.example.test/", 2),
            ("Other Collection", "https://other.example.test/", 1),
        ] {
            db.execute(
                "INSERT INTO items VALUES (?1, ?2, ?3)",
                rusqlite::params![title, json!({"url":url}).to_string(), date],
            )
            .unwrap();
        }
        drop(db);
        let found = records(Browser::Edge, root, "search-collections", "fixture").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].url, "https://collection.example.test/");

        fs::create_dir(root.join("Workspaces")).unwrap();
        fs::write(root.join("Workspaces/WorkspacesCache"), json!({"workspaces":[
            {"id":"fixture-id","name":"Research","connectionUrl":"https://workspace.example.test/"},
            {"id":"../other","name":"Research","connectionUrl":"https://ignored.example.test/"}
        ]}).to_string()).unwrap();
        let found = records(Browser::Edge, root, "search-workspace", "research").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].workspace_id, "fixture-id");
        assert_eq!(found[0].url, "https://workspace.example.test/");
    }

    #[test]
    fn firefox_reads_uncheckpointed_history_without_changing_the_source() {
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path();
        let path = root.join("places.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
            PRAGMA wal_autocheckpoint=0;
            CREATE TABLE moz_places(title, url, last_visit_date, hidden);
            INSERT INTO moz_places VALUES ('Fixture', 'https://wal.example.test/', 10000000, 0);",
        )
        .unwrap();
        let source = fs::read(&path).unwrap();
        let wal = fs::read(root.join("places.sqlite-wal")).unwrap();
        let rows = records(Browser::Firefox, root, "search-history", "fixture").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].url, "https://wal.example.test/");
        assert_eq!(fs::read(&path).unwrap(), source);
        assert_eq!(fs::read(root.join("places.sqlite-wal")).unwrap(), wal);
    }

    #[test]
    fn firefox_detects_the_selected_variant_and_respects_explicit_suffix() {
        let root = tempfile::tempdir().unwrap();
        let stable = root.path().join("xyz.default-release");
        let nightly = root.path().join("abc.default-nightly");
        for profile in [&stable, &nightly] {
            fs::create_dir(profile).unwrap();
            fs::write(profile.join("places.sqlite"), []).unwrap();
        }
        let choice = Browser::Firefox.channel(&json!({"browserApp":"Firefox Nightly"}));
        assert_eq!(
            firefox_directory(root.path(), choice, &json!({})).unwrap(),
            nightly
        );
        assert!(firefox_directory(
            root.path(),
            choice,
            &json!({"profileDirectorySuffix":"missing"})
        )
        .is_err());
    }
}
