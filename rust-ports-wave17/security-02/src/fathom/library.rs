//! The meetings fetched so far. They are searched on this computer, so the copy is kept in the
//! data folder of the extension until another API key is used.
use super::api::{self, Meeting, Pick};
use crate::kit::{self, Fault};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cmp::Reverse,
    collections::HashSet,
    io::Write,
    path::PathBuf,
    sync::{Mutex, MutexGuard},
};
use tezbar_extension_sdk::ExtensionContext;

/// How many pages one press or one opening fetches at most.
pub const PAGES: usize = 5;
const MOST: usize = 2000;
/// Beyond this the older meetings are kept without their transcripts.
const TEXT_BUDGET: usize = 24 * 1024 * 1024;
const FILE: &str = "fathom-meetings.json";
const FRESH: i64 = 5 * 60 * 1000;
const KEPT: i64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    owner: String,
    at: i64,
    cursor: Option<String>,
    teams: Vec<String>,
    meetings: Vec<Meeting>,
}

pub struct Library {
    /// Which API key the meetings belong to.
    owner: String,
    pub at: i64,
    pub cursor: Option<String>,
    pub teams: Vec<String>,
    pub meetings: Vec<Meeting>,
    /// Meetings that were only looked up for a team member.
    others: Vec<Meeting>,
    pub fetching: bool,
    stop: bool,
    pub problem: Option<String>,
    /// Counts the changes, so that a page knows whether it is out of date.
    pub version: u64,
}

pub fn lock() -> MutexGuard<'static, Library> {
    static ALL: Mutex<Library> = Mutex::new(Library {
        owner: String::new(),
        at: 0,
        cursor: None,
        teams: vec![],
        meetings: vec![],
        others: vec![],
        fetching: false,
        stop: false,
        problem: None,
        version: 0,
    });
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

/// A mark that tells keys apart and from which the key cannot be found.
fn owner(key: &str) -> String {
    Sha256::digest(format!("tezbar fathom {key}")).iter().take(16).map(|byte| format!("{byte:02x}")).collect()
}

impl Library {
    pub fn find(&self, id: &str) -> Option<&Meeting> {
        self.meetings.iter().chain(&self.others).find(|it| it.id == id)
    }

    fn merge(&mut self, found: Vec<Meeting>) {
        let new: HashSet<String> = found.iter().map(|it| it.id.clone()).collect();
        self.meetings.retain(|it| !new.contains(&it.id));
        self.meetings.extend(found);
        self.tidy();
    }

    /// Newest first, and not more than fits.
    fn tidy(&mut self) {
        self.meetings.sort_by_cached_key(|it| Reverse(it.date()));
        self.meetings.dedup_by(|a, b| a.id == b.id);
        if self.meetings.len() >= MOST {
            self.meetings.truncate(MOST);
            self.cursor = None;
        }
        let mut used = 0;
        for it in &mut self.meetings {
            used += it.summary.len() + it.transcript.len();
            if used > TEXT_BUDGET && !it.transcript.is_empty() {
                it.transcript = String::new();
                it.index();
            }
        }
    }
}

/// Keeps meetings that are shown outside of the main list.
pub fn remember(found: &[Meeting]) {
    let mut all = lock();
    let new: HashSet<&str> = found.iter().map(|it| it.id.as_str()).collect();
    all.others.retain(|it| !new.contains(it.id.as_str()));
    all.others.splice(0..0, found.iter().cloned());
    all.others.truncate(400);
}

/// Adds a text that was fetched later.
pub fn fill(id: &str, change: impl Fn(&mut Meeting)) {
    let mut all = lock();
    let all = &mut *all;
    for it in all.meetings.iter_mut().chain(&mut all.others).filter(|it| it.id == id) {
        change(it);
        it.index();
    }
}

fn file(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join(FILE)
}

/// Makes the library that of this key: from memory, from the data folder, or empty.
pub async fn open(ctx: &ExtensionContext, key: &str) {
    let owner = owner(key);
    if lock().owner == owner {
        return;
    }
    let path = file(ctx);
    let read = kit::blocking(move || {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let mut saved: Saved = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        saved.meetings.iter_mut().for_each(Meeting::index);
        Ok(saved)
    });
    let age = |saved: &Saved| kit::now().saturating_sub(saved.at);
    let saved = read.await.ok().filter(|saved| saved.owner == owner && (0..KEPT).contains(&age(saved))).unwrap_or_default();
    let mut all = lock();
    if all.owner != owner {
        // A fetch for the old key notices the change and stops.
        let version = all.version + 1;
        *all = Library { owner, at: saved.at, cursor: saved.cursor, teams: saved.teams, meetings: saved.meetings, others: vec![], fetching: false, stop: false, problem: None, version };
    }
}

async fn save(ctx: &ExtensionContext) -> Result<(), String> {
    let path = file(ctx);
    kit::blocking(move || {
        let bytes = {
            let mut all = lock();
            let saved = Saved {
                owner: all.owner.clone(),
                at: all.at,
                cursor: all.cursor.clone(),
                teams: all.teams.clone(),
                meetings: std::mem::take(&mut all.meetings),
            };
            let bytes = serde_json::to_vec(&saved);
            all.meetings = saved.meetings;
            bytes.map_err(|e| e.to_string())?
        };
        let folder = path.parent().ok_or("There is no data folder")?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let mut temporary = tempfile::NamedTempFile::new_in(folder).map_err(|e| e.to_string())?;
        temporary.write_all(&bytes).map_err(|e| e.to_string())?;
        temporary.persist(&path).map(|_| ()).map_err(|e| e.to_string())
    })
    .await
}

/// Only one fetch runs at a time, and its mark goes away however it ends.
struct Busy(String);

impl Busy {
    fn begin(key: &str) -> Option<Self> {
        let mut all = lock();
        if all.fetching {
            return None;
        }
        (all.fetching, all.stop, all.problem) = (true, false, None);
        all.version += 1;
        Some(Self(owner(key)))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        let mut all = lock();
        if all.owner == self.0 {
            all.fetching = false;
            all.version += 1;
        }
    }
}

pub fn stop() {
    let mut all = lock();
    all.stop = true;
    all.version += 1;
}

#[derive(Clone, Copy, PartialEq)]
pub enum From {
    /// The newest meetings.
    Start,
    /// Where the last fetch ended.
    Cursor,
}

async fn fetch(ctx: &ExtensionContext, key: &str, from: From, pages: usize) -> Result<(), Fault> {
    let mine = owner(key);
    let mut cursor = match from {
        From::Start => None,
        From::Cursor => lock().cursor.clone(),
    };
    let known: HashSet<String> = lock().meetings.iter().map(|it| it.id.clone()).collect();
    let (mut seen, mut joined) = (HashSet::new(), false);
    for number in 0..pages {
        let teams = async {
            // The list works without the names of the teams.
            if from == From::Start && number == 0 { api::teams(key).await.ok() } else { None }
        };
        let (found, teams) = tokio::join!(api::meetings(key, Pick::All, cursor.as_deref()), teams);
        let (found, next) = found?;
        let mut all = lock();
        if all.owner != mine {
            return Ok(());
        }
        if let Some(teams) = teams {
            all.teams = teams;
        }
        joined |= found.iter().any(|it| known.contains(&it.id));
        seen.extend(found.iter().map(|it| it.id.clone()));
        all.merge(found);
        cursor = next;
        if from == From::Cursor {
            all.cursor = cursor.clone();
        }
        all.version += 1;
        let over = all.stop || cursor.is_none();
        drop(all);
        let _ = ctx.invalidate();
        if over {
            break;
        }
    }
    if from == From::Start {
        let mut all = lock();
        // Meetings that Fathom no longer lists between the ones just seen were deleted there.
        let end = all.meetings.iter().rposition(|it| seen.contains(&it.id)).map_or(0, |at| at + 1);
        let whole = cursor.is_none();
        let mut place = 0;
        all.meetings.retain(|it| {
            place += 1;
            seen.contains(&it.id) || (place > end && !whole)
        });
        // The older ones follow directly when something known was reached; then the old end counts.
        if !(joined && all.meetings.len() > seen.len()) {
            all.cursor = cursor;
        }
    }
    lock().at = kit::now();
    if save(ctx).await.is_err() {
        lock().problem = Some("The meetings could not be saved for the next time.".into());
    }
    Ok(())
}

/// Fetches while the page waits.
pub async fn first(ctx: &ExtensionContext, key: &str) -> Result<(), Fault> {
    let Some(_busy) = Busy::begin(key) else { return Ok(()) };
    fetch(ctx, key, From::Start, 1).await
}

/// Fetches in the background. The page is told after every step.
pub fn more(ctx: &ExtensionContext, key: &str, from: From, pages: usize) -> Result<(), String> {
    let Some(busy) = Busy::begin(key) else { return Ok(()) };
    let (task, key) = (ctx.clone(), key.to_owned());
    ctx.spawn(async move {
        let done = fetch(&task, &key, from, pages).await;
        if let Err(fault) = done {
            lock().problem = Some(fault.message);
        }
        drop(busy);
        let _ = task.invalidate();
    })
}

/// Whether the newest meetings should be asked for again.
pub fn stale() -> bool {
    kit::now().saturating_sub(lock().at) > FRESH
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fathom::api::tests::sample;

    fn library() -> Library {
        Library { owner: owner("k"), at: 0, cursor: Some("c".into()), teams: vec![], meetings: vec![], others: vec![], fetching: false, stop: false, problem: None, version: 0 }
    }

    #[test]
    fn newer_copies_replace_older_ones() {
        let mut all = library();
        all.merge(vec![sample(1, "Old", "2026-01-01T00:00:00Z"), sample(2, "B", "2026-02-01T00:00:00+05:00")]);
        all.merge(vec![sample(1, "New", "2026-01-01T00:00:00Z"), sample(3, "C", "2026-01-31T23:00:00Z")]);
        let titles: Vec<&str> = all.meetings.iter().map(|it| it.title.as_str()).collect();
        assert_eq!(titles, ["C", "B", "New"]);
        assert_eq!(all.find("1").unwrap().title, "New");
    }

    #[test]
    fn old_transcripts_make_room() {
        let mut all = library();
        let mut long = |id, created: &str| {
            let mut it = sample(id, "T", created);
            it.transcript = "word ".repeat(TEXT_BUDGET / 8);
            it.index();
            it
        };
        let two = vec![long(1, "2026-01-01T00:00:00Z"), long(2, "2026-02-01T00:00:00Z")];
        all.merge(two);
        assert!(!all.meetings[0].transcript.is_empty() && all.meetings[1].transcript.is_empty());
        assert!(!all.meetings[1].has(&["word".into()]) && all.meetings[1].has(&["agreed".into()]));
    }

    #[test]
    fn keys_leave_only_a_mark() {
        assert_eq!(owner("abc").len(), 32);
        assert!(owner("abc") != owner("abd") && !owner("abc").contains("abc"));
    }
}
