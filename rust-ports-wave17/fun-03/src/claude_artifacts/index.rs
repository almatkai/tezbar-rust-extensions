//! `~/.claude/artifacts.json`: the list of published artifacts that a hook of Claude Code keeps.
use crate::{files, kit::{self, text}};
use chrono::{NaiveDate, Utc};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, TryLockError},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};
use tezbar_port_kit::web;

/// A list of artifacts is far smaller; anything above is something else.
const LIMIT: u64 = 32 * 1024 * 1024;
/// How long the recorder may keep the file for itself.
const PATIENCE: Duration = Duration::from_secs(10);

pub fn folder() -> PathBuf {
    files::home().join(".claude")
}

pub fn path() -> PathBuf {
    folder().join("artifacts.json")
}

pub enum Index {
    Missing,
    /// Why it cannot be read.
    Broken(String),
    /// Newest first.
    Ready(Vec<Value>),
}

/// Both addresses are in use; the form of the id says which one belongs to it.
fn address(id: &str) -> Option<String> {
    let uuid = id.len() == 36 && id.char_indices().all(|(at, c)| if [8, 13, 18, 23].contains(&at) { c == '-' } else { c.is_ascii_hexdigit() });
    let plain = !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
    plain.then(|| format!("https://claude.ai/{}artifact/{id}", if uuid { "code/" } else { "" }))
}

/// The last part of a path from any system.
pub fn base(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default()
}

/// One entry as this extension uses it. Hooks and people write partial entries too.
fn entry(raw: &Value) -> Option<Value> {
    let id = text(raw, "id");
    let url = web::safe_link(text(raw, "url")).or_else(|| address(id)).filter(|_| !id.is_empty())?;
    let or = |first: &str, second: &str| if first.is_empty() { second.to_owned() } else { first.to_owned() };
    let cwd = text(raw, "cwd");
    Some(json!({
        "id": id, "title": kit::clip(&kit::line(&or(text(raw, "title"), id)), 300), "url": url,
        "updated": text(raw, "updated"), "shared": raw["owner"] == "shared",
        "project": kit::line(&or(text(raw, "project"), base(cwd))), "cwd": cwd,
    }))
}

/// A day such as 2026-07-25; a time after it does not matter.
pub fn date(raw: &str) -> Option<NaiveDate> {
    let (day, rest) = raw.split_at_checked(10)?;
    let digits = day.char_indices().all(|(at, c)| if at == 4 || at == 7 { c == '-' } else { c.is_ascii_digit() });
    (digits && (rest.is_empty() || rest.starts_with(['T', ' ']))).then(|| NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()).flatten()
}

pub fn age(updated: &str, today: NaiveDate) -> String {
    let Some(date) = date(updated) else { return "No date".into() };
    match today.signed_duration_since(date).num_days() {
        ..=-1 => "Upcoming".into(),
        0 => "Today".into(),
        1 => "Yesterday".into(),
        days @ 2..=6 => format!("{days}d ago"),
        days @ 7..=29 => format!("{}w ago", days / 7),
        days @ 30..=364 => format!("{}mo ago", days / 30),
        days => format!("{}y ago", days / 365),
    }
}

/// Both forms a file may have: a bare list, or an object that holds it.
fn rows(content: &Value) -> Option<&Vec<Value>> {
    content.as_array().or_else(|| content["artifacts"].as_array())
}

fn parse(raw: &[u8]) -> Result<Value, String> {
    if raw.trim_ascii().is_empty() {
        return Err("The file is empty. Writing it was probably interrupted.".into());
    }
    let content: Value = serde_json::from_slice(raw).map_err(|error| format!("The file is not valid JSON: {error}"))?;
    if rows(&content).is_some() { Ok(content) } else { Err("The file holds no list of artifacts.".into()) }
}

pub fn read() -> Index {
    let path = path();
    let raw = match fs::metadata(&path).and_then(|info| if info.len() > LIMIT { Err(ErrorKind::FileTooLarge.into()) } else { fs::read(&path) }) {
        Ok(raw) => raw,
        Err(error) if error.kind() == ErrorKind::NotFound => return Index::Missing,
        Err(error) => return Index::Broken(error.to_string()),
    };
    match parse(&raw) {
        Ok(content) => Index::Ready(sorted(rows(&content).into_iter().flatten().filter_map(entry))),
        Err(why) => Index::Broken(why),
    }
}

/// One entry per id, where the last one counts; newest first, then the ones without a date.
fn sorted(entries: impl Iterator<Item = Value>) -> Vec<Value> {
    let by_id: HashMap<String, Value> = entries.map(|entry| (text(&entry, "id").to_owned(), entry)).collect();
    let mut entries: Vec<Value> = by_id.into_values().collect();
    entries.sort_by_cached_key(|entry| (std::cmp::Reverse(date(text(entry, "updated"))), text(entry, "title").to_lowercase(), text(entry, "id").to_owned()));
    entries
}

/// Changes when the file does.
pub fn fingerprint(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    fs::metadata(path).ok().map(|info| (info.len(), info.modified().ok()))
}

/// Adds entries that are not there yet. Everything in the file stays as it is, and the old file
/// is copied aside first. Returns how many were added and where the copy is.
pub fn add(new: &[Value]) -> Result<(usize, Option<PathBuf>), String> {
    let failed = |error: std::io::Error| format!("Could not change the artifact index: {error}");
    fs::create_dir_all(folder()).map_err(failed)?;
    // The recorder takes the same lock before it writes.
    let mut name = path().into_os_string();
    name.push(".lock");
    // Windows locks only files that are open for reading or for writing anywhere in them.
    let lock = File::options().read(true).append(true).create(true).open(name).map_err(failed)?;
    let until = Instant::now() + PATIENCE;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::Error(error)) => return Err(failed(error)),
            Err(TryLockError::WouldBlock) if Instant::now() >= until => {
                return Err("Claude Code is writing the artifact index right now. Try again in a moment.".into());
            }
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    // A link stays a link: the file it leads to is changed.
    let path = fs::canonicalize(path()).unwrap_or_else(|_| path());
    for _ in 0..5 {
        let before = fingerprint(&path);
        let old = match fs::read(&path) {
            Ok(old) => old,
            Err(error) if error.kind() == ErrorKind::NotFound => vec![],
            Err(error) => return Err(failed(error)),
        };
        let blank = old.trim_ascii().is_empty();
        let mut content = if blank { json!({"version": 1, "artifacts": []}) } else { parse(&old)? };
        if content.is_array() {
            content = json!({"version": 1, "artifacts": content.take()});
        }
        let known: HashSet<String> = kit::array(&content["artifacts"]).iter().map(|row| text(row, "id").to_owned()).collect();
        let added: Vec<Value> = new.iter().filter(|row| !known.contains(text(row, "id"))).cloned().collect();
        let count = added.len();
        if count == 0 {
            return Ok((0, None));
        }
        if let Some(list) = content["artifacts"].as_array_mut() {
            list.extend(added);
        }
        let above = path.parent().unwrap_or(Path::new("."));
        let mut fresh = tempfile::Builder::new().prefix("artifacts.json.").tempfile_in(above).map_err(failed)?;
        serde_json::to_writer_pretty(&mut fresh, &content).map_err(|_| "Could not write the artifact index")?;
        fresh.write_all(b"\n").and_then(|()| fresh.as_file().sync_all()).map_err(failed)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let usual = fs::metadata(&path).map(|info| info.permissions()).unwrap_or(fs::Permissions::from_mode(0o644));
            fresh.as_file().set_permissions(usual).map_err(failed)?;
        }
        let copy = above.join(format!("artifacts.json.backup-{}-{}", Utc::now().format("%Y-%m-%dT%H-%M-%S"), &kit::unique()[..8]));
        if !blank {
            File::options().write(true).create_new(true).open(&copy).and_then(|mut file| file.write_all(&old)).map_err(failed)?;
        }
        // A program that ignores the lock may have written meanwhile. Then its version counts.
        if fingerprint(&path) != before {
            let _ = fs::remove_file(&copy);
            continue;
        }
        fresh.persist(&path).map_err(|error| failed(error.error))?;
        return Ok((count, (!blank).then_some(copy)));
    }
    Err("Another program keeps changing the artifact index. Try again in a moment.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_completed() {
        let slug = entry(&json!({"id": "Xu57qA1gp4AUrcd6bZ9t8V", "cwd": "/srv/работа/проект/"})).unwrap();
        assert_eq!((text(&slug, "url"), text(&slug, "title"), text(&slug, "project")), ("https://claude.ai/artifact/Xu57qA1gp4AUrcd6bZ9t8V", "Xu57qA1gp4AUrcd6bZ9t8V", "проект"));
        let old = entry(&json!({"id": "01234567-89ab-cdef-0123-456789abcdef", "title": "🎨 Board", "url": "javascript:x", "owner": "shared"})).unwrap();
        assert_eq!((text(&old, "url"), &old["shared"]), ("https://claude.ai/code/artifact/01234567-89ab-cdef-0123-456789abcdef", &json!(true)));
        for bad in [json!(null), json!("x"), json!({"title": "no id", "url": "https://claude.ai/x"}), json!({"id": 5}), json!({"id": "../x"})] {
            assert!(entry(&bad).is_none(), "{bad}");
        }
        assert_eq!((base("C:\\srv\\app"), base("/"), base("")), ("app", "", ""));
    }

    #[test]
    fn days_are_named() {
        let today = date("2026-07-25").unwrap();
        let ages = ["2026-07-26", "2026-07-25T10:00", "2026-07-24", "2026-07-20", "2026-07-18", "2026-06-25", "2026-06-24", "2025-07-26", "2025-07-25", "2020-01-01"].map(|day| age(day, today));
        assert_eq!(ages, ["Upcoming", "Today", "Yesterday", "5d ago", "1w ago", "1mo ago", "1mo ago", "12mo ago", "1y ago", "6y ago"]);
        for bad in ["", "2026-02-30", "2026-07-25oops", "2026-7-25", "вчера был день", "true"] {
            assert_eq!(age(bad, today), "No date", "{bad}");
        }
    }

    #[test]
    fn the_order_is_newest_first() {
        let rows = [("a", "Old", "2026-01-01"), ("b", "zeta", ""), ("c", "Alpha", "bad"), ("d", "New", "2026-07-01"), ("a", "Newest", "2026-08-01")];
        let list = sorted(rows.iter().filter_map(|(id, title, updated)| entry(&json!({"id": id, "title": title, "updated": updated}))));
        assert_eq!(list.iter().map(|row| text(row, "title")).collect::<Vec<_>>(), ["Newest", "New", "Alpha", "zeta"]);
    }

    #[test]
    fn damaged_files_are_named() {
        assert!(parse(b" \n").unwrap_err().contains("empty"));
        assert!(parse(b"{\"artifacts\": [").unwrap_err().contains("valid JSON"));
        for other in ["{}", "{\"artifacts\": {}}", "5"] {
            assert!(parse(other.as_bytes()).unwrap_err().contains("no list"), "{other}");
        }
        assert!(parse(b"[]").is_ok() && parse(b"{\"artifacts\":[]}").is_ok());
    }
}
