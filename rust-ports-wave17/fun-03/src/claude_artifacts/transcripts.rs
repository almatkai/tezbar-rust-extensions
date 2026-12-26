//! Finds published artifacts in the transcripts that Claude Code keeps of its sessions.
use super::index;
use crate::kit::{self, text};
use chrono::{DateTime, Local};
use regex::{bytes, Regex};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const THREADS: usize = 6;
/// Folders inside folders; Claude Code uses two or three levels.
const DEPTH: usize = 12;

#[derive(Default)]
pub struct Scan {
    /// Entries in the form of the index, newest first.
    pub artifacts: Vec<Value>,
    pub files: usize,
    /// Files and folders that could not be read.
    pub unread: usize,
}

type Found = HashMap<String, (Option<i64>, Value)>;

pub fn folder() -> PathBuf {
    index::folder().join("projects")
}

/// Links are not followed, so a loop cannot trap the search.
fn collect(folder: &Path, depth: usize, files: &mut Vec<PathBuf>, unread: &mut usize) {
    let Ok(entries) = fs::read_dir(folder) else {
        *unread += 1;
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() && depth < DEPTH => collect(&path, depth + 1, files, unread),
            Ok(kind) if kind.is_file() && path.extension().is_some_and(|ending| ending == "jsonl") => files.push(path),
            _ => {}
        }
    }
}

/// The artifact a line tells about, if the user published it with this line. Lists of artifacts and
/// texts that only mention an address are something else.
fn published(line: &Value, address: &Regex) -> Option<(Option<i64>, Value)> {
    let result = &line["toolUseResult"];
    let url = address.find(text(result, "url"))?.as_str();
    let named = ["title", "artifact_id", "path"].iter().any(|name| result[*name].is_string());
    let own = result.get("audience").is_none_or(|audience| audience == "owner");
    if !named || !own || !result["version"].is_string() {
        return None;
    }
    let id = url.rsplit('/').next().filter(|id| !id.is_empty())?;
    let at = DateTime::parse_from_rfc3339(text(line, "timestamp")).ok();
    let title = kit::line(text(result, "title"));
    let mut entry = json!({"id": id, "title": if title.is_empty() { id } else { &title }, "url": url, "owner": "mine"});
    if let Some(at) = at {
        entry["updated"] = json!(at.with_timezone(&Local).format("%Y-%m-%d").to_string());
    }
    let cwd = text(line, "cwd");
    if !cwd.is_empty() {
        entry["project"] = json!(index::base(cwd));
        entry["cwd"] = json!(cwd);
    }
    Some((at.map(|at| at.timestamp_millis()), entry))
}

/// Of two reports about one artifact the later one counts; one without a time never replaces another.
fn keep(found: &mut Found, (at, entry): (Option<i64>, Value)) {
    let id = text(&entry, "id").to_owned();
    if found.get(&id).is_none_or(|(known, _)| at.is_some() && at > *known) {
        found.insert(id, (at, entry));
    }
}

fn read(path: &Path, marker: &bytes::Regex, address: &Regex, found: &mut Found) -> std::io::Result<()> {
    let mut reader = BufReader::with_capacity(256 * 1024, File::open(path)?);
    let mut line = vec![];
    while reader.read_until(b'\n', &mut line)? > 0 {
        if marker.is_match(&line) {
            // The last line of a running session may be incomplete.
            let entry = serde_json::from_slice(&line).ok().and_then(|line| published(&line, address));
            if let Some(entry) = entry {
                keep(found, entry);
            }
        }
        line.clear();
    }
    Ok(())
}

pub fn scan(folder: &Path) -> Scan {
    let mut scan = Scan::default();
    if !folder.is_dir() {
        return scan;
    }
    let (Ok(marker), Ok(address)) = (bytes::Regex::new("/artifact/"), Regex::new(r"https://claude\.ai/(?:code/)?artifact/[A-Za-z0-9_-]{16,64}")) else { return scan };
    let mut files = vec![];
    collect(folder, 0, &mut files, &mut scan.unread);
    let next = AtomicUsize::new(0);
    let work = || {
        let (mut found, mut done, mut unread) = (Found::new(), 0, 0);
        while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
            match read(path, &marker, &address, &mut found) {
                Ok(()) => done += 1,
                Err(_) => unread += 1,
            }
        }
        (found, done, unread)
    };
    let mut all = Found::new();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..THREADS.min(files.len())).map(|_| scope.spawn(work)).collect();
        for worker in workers {
            let Ok((found, done, unread)) = worker.join() else {
                scan.unread += 1;
                continue;
            };
            scan.files += done;
            scan.unread += unread;
            for entry in found.into_values() {
                keep(&mut all, entry);
            }
        }
    });
    let mut artifacts: Vec<(Option<i64>, Value)> = all.into_values().collect();
    artifacts.sort_by_cached_key(|(at, entry)| (std::cmp::Reverse(*at), text(entry, "id").to_owned()));
    scan.artifacts = artifacts.into_iter().map(|(_, entry)| entry).collect();
    scan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(id: &str, title: &str, time: &str) -> Value {
        json!({"timestamp": time, "cwd": "/srv/проект", "toolUseResult": {"url": format!("https://claude.ai/artifact/{id}"), "title": title, "version": "1", "audience": "owner"}})
    }

    #[test]
    fn only_own_publications_count() {
        let address = Regex::new(r"https://claude\.ai/(?:code/)?artifact/[A-Za-z0-9_-]{16,64}").unwrap();
        let good = line("AAAAAAAAAAAAAAAAAAAA", "Доска 🎨", "2026-07-25T12:00:00Z");
        let (at, entry) = published(&good, &address).unwrap();
        assert_eq!((at, text(&entry, "title"), text(&entry, "project")), (Some(1_784_980_800_000), "Доска 🎨", "проект"));
        for (field, value) in [("version", json!(3)), ("audience", json!("org")), ("audience", json!(null)), ("url", json!("https://example.com/artifact/AAAAAAAAAAAAAAAAAAAA"))] {
            let mut bad = good.clone();
            bad["toolUseResult"][field] = value;
            assert!(published(&bad, &address).is_none(), "{field}");
        }
        for odd in [json!(null), json!([1]), json!({"toolUseResult": "https://claude.ai/artifact/AAAAAAAAAAAAAAAAAAAA"})] {
            assert!(published(&odd, &address).is_none());
        }
    }

    #[test]
    fn transcripts_are_searched() {
        let folder = tempfile::tempdir().unwrap();
        let deep = folder.path().join("a").join("b");
        fs::create_dir_all(&deep).unwrap();
        let (a, b) = ("AAAAAAAAAAAAAAAAAAAA", "BBBBBBBBBBBBBBBBBBBB");
        let first = [line(a, "Old", "2026-07-01T00:00:00Z").to_string(), "not json /artifact/".into(), line(b, "Other", "2026-07-02T00:00:00Z").to_string()].join("\n");
        fs::write(folder.path().join("a/1.jsonl"), first).unwrap();
        let second = [line(a, "New", "2026-07-03T00:00:00Z").to_string(), line(a, "Undated", "").to_string(), "{\"toolUseResult\": {\"url\": \"https://claude.ai/artifact/CC".into()].join("\r\n");
        fs::write(deep.join("2.jsonl"), second).unwrap();
        fs::write(deep.join("notes.txt"), line("DDDDDDDDDDDDDDDDDDDD", "No", "").to_string()).unwrap();
        let found = scan(folder.path());
        assert_eq!(found.artifacts.iter().map(|row| text(row, "title")).collect::<Vec<_>>(), ["New", "Other"]);
        assert_eq!((found.files, found.unread), (2, 0));
        let none = scan(&folder.path().join("none"));
        assert_eq!((none.artifacts.len(), none.files, none.unread), (0, 0, 0));
    }
}
