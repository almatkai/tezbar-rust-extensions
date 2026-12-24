//! Profile and SQLite snapshot handling adapted from the wave 5 browser launchers.

use crate::{text, web_url};
use rusqlite::{params_from_iter, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

const MAX_DB: u64 = 256 * 1024 * 1024;
const MAX_JSON: u64 = 32 * 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
}

pub struct Page {
    pub title: String,
    pub url: String,
    pub detail: String,
}

impl Page {
    fn new(title: &str, url: &str, detail: &str) -> Option<Self> {
        let url = web_url(url)?;
        Some(Self {
            title: if title.trim().is_empty() { &url } else { title }.chars().take(512).collect(),
            url,
            detail: detail.chars().take(512).collect(),
        })
    }
}

pub fn component(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 240
        && !value.ends_with(['.', ' '])
        && !value.contains(['/', '\\', ':'])
        && !value.chars().any(char::is_control)
}

pub fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| "Could not locate the home directory".into())
}

fn direct(path: &Path, directory: bool) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Profile entry is a reparse point"));
        }
    }
    if (directory && meta.is_dir()) || (!directory && meta.is_file()) {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidInput, "Unexpected profile entry type"))
    }
}

fn limited_file(path: &Path, limit: u64) -> io::Result<io::Take<File>> {
    direct(path, false)?;
    let file = File::open(path)?;
    if file.metadata()?.len() > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Browser data exceeds the size limit"));
    }
    Ok(file.take(limit + 1))
}

fn read_json(path: &Path) -> Result<Value, String> {
    let mut bytes = Vec::new();
    limited_file(path, MAX_JSON)
        .and_then(|mut file| file.read_to_end(&mut bytes))
        .map_err(|error| format!("Could not read browser data: {error}"))?;
    if bytes.len() as u64 > MAX_JSON {
        return Err("Browser data exceeds the size limit".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "Unexpected browser data format".into())
}

pub fn last_profile(root: &Path) -> String {
    read_json(&root.join("Local State"))
        .ok()
        .and_then(|value| value["profile"]["last_used"].as_str().filter(|id| component(id)).map(str::to_owned))
        .unwrap_or_else(|| "Default".into())
}

pub fn profiles(root: &Path) -> Vec<Profile> {
    let mut result: Vec<_> = read_json(&root.join("Local State")).ok()
        .and_then(|value| value["profile"]["info_cache"].as_object().cloned())
        .into_iter().flatten()
        .filter(|(id, _)| component(id) && direct(&root.join(id), true).is_ok())
        .take(32)
        .map(|(id, value)| {
            let name = text(&value, "name").trim();
            let name = if name.is_empty() { id.clone() } else { name.chars().take(160).collect() };
            Profile { id, name }
        })
        .collect();
    if result.is_empty() {
        result.push(Profile { id: "Default".into(), name: "Default".into() });
    }
    result
}

pub fn firefox_profile(root: &Path) -> Option<PathBuf> {
    let mut profiles: Vec<_> = fs::read_dir(root).ok()?.flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".default-release"))
        .map(|entry| entry.path())
        .filter(|path| direct(path, true).is_ok())
        .collect();
    profiles.sort();
    profiles.into_iter().next()
}

fn snapshot_query<T>(
    path: &Path,
    read: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> Result<T, String> {
    let snapshot = tempfile::tempdir().map_err(|error| error.to_string())?;
    let db = snapshot.path().join("history.sqlite");
    let wal = path.with_file_name(format!("{}-wal", path.file_name().unwrap_or_default().to_string_lossy()));
    let copy = |source: &Path, dest: &Path| -> io::Result<()> {
        let mut file = limited_file(source, MAX_DB)?;
        if io::copy(&mut file, &mut File::create(dest)?)? > MAX_DB {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Browser data exceeds the size limit"));
        }
        Ok(())
    };
    copy(path, &db).map_err(|error| format!("Could not read history: {error}"))?;
    match copy(&wal, &snapshot.path().join("history.sqlite-wal")) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Could not read history WAL: {error}")),
    }
    let db = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "Could not open the history snapshot")?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")
        .map_err(|_| "Could not configure the history snapshot")?;
    read(&db).map_err(|_| "Could not query the history snapshot. Try refreshing.".into())
}

#[derive(Clone, Copy)]
pub enum HistoryFormat {
    Chromium,
    Gecko,
    Safari,
    Orion,
}

pub fn history(dir: &Path, format: HistoryFormat, query: &str, limit: usize) -> Result<Vec<Page>, String> {
    use HistoryFormat::*;
    let (file, table, url, title, stamp, unix) = match format {
        Chromium => ("History", "urls", "url", "title", "last_visit_time", "last_visit_time/1000000-11644473600"),
        Gecko => ("places.sqlite", "moz_places", "url", "title", "last_visit_date", "last_visit_date/1000000"),
        Safari => ("History.db", "history_items i JOIN history_visits v ON v.history_item=i.id",
                   "i.url", "v.title", "v.visit_time", "v.visit_time+978307200"),
        Orion => ("history", "history_items", "url", "title", "last_visit_time", "last_visit_time+978307200"),
    };
    direct(dir, true).map_err(|error| format!("Could not read browser profile: {error}"))?;
    // Only fixed schema fragments enter SQL. User search terms are bound as literal text.
    let terms: Vec<_> = query.split_whitespace().take(32).collect();
    let clause = format!(" AND (instr(lower({title}),lower(?))>0 OR instr(lower({url}),lower(?))>0)");
    let filter_hidden = if matches!(format, Gecko) { " AND hidden=0" } else { "" };
    let where_terms = clause.repeat(terms.len());
    let limit = limit.min(100);
    let sql = format!(
        "WITH matches AS (
           SELECT coalesce(substr({title},1,512),'') AS title, {url} AS url, {stamp} AS stamp,
                  datetime({unix},'unixepoch','localtime') AS visited,
                  row_number() OVER (PARTITION BY {url} ORDER BY {stamp} DESC) AS duplicate
           FROM {table} WHERE {stamp} IS NOT NULL AND length({url})<=8192
              AND (lower({url}) LIKE 'http://%' OR lower({url}) LIKE 'https://%'){filter_hidden}{where_terms}
         ) SELECT title,url,visited FROM matches WHERE duplicate=1 ORDER BY stamp DESC,url LIMIT {limit}"
    );
    snapshot_query(&dir.join(file), |db| {
        let mut statement = db.prepare(&sql)?;
        let mut rows = statement.query(params_from_iter(terms.iter().flat_map(|term| [term, term])))?;
        let mut pages = Vec::new();
        while let Some(row) = rows.next()? {
            let title: String = row.get(0)?;
            let url: String = row.get(1)?;
            let visited: Option<String> = row.get(2)?;
            if let Some(page) = Page::new(&title, &url, visited.as_deref().unwrap_or("")) {
                pages.push(page);
            }
        }
        Ok(pages)
    })
}

pub fn matches(query: &str, fields: &[&str]) -> bool {
    let fields: Vec<_> = fields.iter().map(|field| field.to_lowercase()).collect();
    query.to_lowercase().split_whitespace().all(|term| fields.iter().any(|field| field.contains(term)))
}

pub fn bookmarks(dir: &Path, query: &str) -> Result<Vec<Page>, String> {
    fn visit(entry: &Value, query: &str, parents: &mut Vec<String>, result: &mut Vec<Page>) {
        if parents.len() >= 40 || result.len() >= 100 {
            return;
        }
        let title = text(entry, "name");
        if entry["type"] == "url" {
            let link = text(entry, "url");
            let folder = parents.join(" / ");
            if matches(query, &[title, link, &folder]) {
                result.extend(Page::new(title, link, &folder));
            }
        } else if let Some(children) = entry["children"].as_array() {
            parents.push(title.chars().take(128).collect());
            for child in children {
                visit(child, query, parents, result);
            }
            parents.pop();
        }
    }
    direct(dir, true).map_err(|error| format!("Could not read Vivaldi profile: {error}"))?;
    let data = read_json(&dir.join("Bookmarks"))?;
    let mut result = Vec::new();
    if let Some(roots) = data["roots"].as_object() {
        for root in roots.values() {
            visit(root, query, &mut Vec::new(), &mut result);
        }
    }
    Ok(result)
}
