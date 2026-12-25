//! What the user has on the watchlist, rated and watched, so that every title offers the right actions.
//!
//! It is read in the background while a list is on screen. As long as a part is unknown, both
//! actions are offered ("Add to" and "Remove from"). Nothing of it is written to a file.
use super::{
    api::{self, Query},
    media,
};
use crate::kit::{array, text, Fault};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::{LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;

const FRESH: Duration = Duration::from_secs(300);
/// Longer lists are not read to the end, and then count as unknown.
const PARTS: u64 = 50;

#[derive(Default)]
struct Known {
    /// Keys such as "movie:12".
    listed: Option<HashSet<String>>,
    ratings: Option<HashMap<String, u64>>,
    /// Keys such as "movie:12" and "show:7", and "7:1:2" for an episode.
    watched: Option<HashSet<String>>,
    /// The key of what the user is checked in to, if anything.
    watching: Option<String>,
    /// Entries that this extension took out of a list. Trakt may go on sending them for a while.
    gone: HashSet<String>,
    read: Option<Instant>,
    running: bool,
    /// Grows with every change made here.
    edits: u64,
    /// Grows whenever a drawing may look different.
    version: u64,
}

static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);

fn known() -> MutexGuard<'static, Known> {
    KNOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn seen_as(item: &Value) -> String {
    match text(item, "kind") {
        "episode" => format!("{}:{}:{}", item["show"]["id"], item["season"], item["number"]),
        _ => media::key(item),
    }
}

async fn watchlist(ctx: &ExtensionContext) -> Result<HashSet<String>, Fault> {
    let query: Query = &[("sort_by", "added"), ("sort_how", "desc")];
    let (movies, shows) = tokio::join!(api::all(ctx, "/sync/watchlist/movies/added", query, PARTS), api::all(ctx, "/sync/watchlist/shows/added", query, PARTS));
    Ok(movies?.iter().chain(&shows?).filter_map(|entry| Some(media::key(&media::item("", entry)?))).collect())
}

async fn ratings(ctx: &ExtensionContext) -> Result<HashMap<String, u64>, Fault> {
    let read = |path| api::all(ctx, path, &[], PARTS);
    let (movies, shows, episodes) = tokio::join!(read("/sync/ratings/movies"), read("/sync/ratings/shows"), read("/sync/ratings/episodes"));
    let entries = movies?.into_iter().chain(shows?).chain(episodes?);
    Ok(entries.filter_map(|entry| Some((media::key(&media::item("", &entry)?), entry["rating"].as_u64()?))).collect())
}

fn watched_keys(movies: &Value, shows: &Value) -> HashSet<String> {
    let played = |entry: &&Value| entry["plays"].as_u64().unwrap_or(0) > 0;
    let mut keys: HashSet<String> = array(movies).iter().filter(played).filter_map(|entry| Some(format!("movie:{}", media::id(&entry["movie"])?))).collect();
    for entry in array(shows).iter().filter(played) {
        let Some(show) = media::id(&entry["show"]) else { continue };
        keys.insert(format!("show:{show}"));
        for season in array(&entry["seasons"]) {
            keys.extend(array(&season["episodes"]).iter().filter(played).map(|episode| format!("{show}:{}:{}", season["number"], episode["number"])));
        }
    }
    keys
}

async fn history(ctx: &ExtensionContext) -> Result<HashSet<String>, Fault> {
    let (movies, shows) = tokio::join!(api::get(ctx, "/sync/watched/movies", &[]), api::get(ctx, "/sync/watched/shows", &[]));
    Ok(watched_keys(&movies?.data, &shows?.data))
}

async fn now_watching(ctx: &ExtensionContext) -> Option<String> {
    let answer = api::get(ctx, "/users/me/watching", &[]).await.ok()?.data;
    Some(media::key(&media::item("", &answer)?))
}

/// Starts reading in the background, unless that was done a moment ago.
pub fn refresh(ctx: &ExtensionContext) {
    let begun = {
        let mut known = known();
        if known.running || known.read.is_some_and(|at| at.elapsed() < FRESH) {
            return;
        }
        known.running = true;
        known.edits
    };
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let (listed, ratings, watched, watching) = tokio::join!(watchlist(&ctx), ratings(&ctx), history(&ctx), now_watching(&ctx));
        let mut known = known();
        known.running = false;
        // What was read may be from before a change that was made here meanwhile.
        if known.edits == begun {
            (known.listed, known.ratings, known.watched, known.watching) = (listed.ok(), ratings.ok(), watched.ok(), watching);
            // What could not be read is tried again after half a minute.
            let whole = known.listed.is_some() && known.ratings.is_some() && known.watched.is_some();
            let spent = if whole { Duration::ZERO } else { FRESH - Duration::from_secs(30) };
            known.read = Instant::now().checked_sub(spent);
            known.version += 1;
        }
    });
}

/// Waits a little for the reading, so that most lists are right at the first drawing.
pub async fn settle() {
    for _ in 0..24 {
        if !known().running {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Forgets everything, when somebody signs out.
pub fn clear() {
    let mut known = known();
    let (edits, version, running) = (known.edits + 1, known.version + 1, known.running);
    *known = Known { edits, version, running, ..Known::default() };
}

pub fn version() -> u64 {
    known().version
}

pub fn edits() -> u64 {
    known().edits
}

pub fn listed(item: &Value) -> Option<bool> {
    known().listed.as_ref().map(|keys| keys.contains(&media::key(item)))
}

/// The rating, or `None` inside when there is none.
pub fn rating(item: &Value) -> Option<Option<u64>> {
    known().ratings.as_ref().map(|all| all.get(&media::key(item)).copied())
}

pub fn watched(item: &Value) -> Option<bool> {
    known().watched.as_ref().map(|keys| keys.contains(&seen_as(item)))
}

pub fn watching(item: &Value) -> bool {
    known().watching.as_deref() == Some(&media::key(item))
}

fn change(work: impl FnOnce(&mut Known)) {
    let mut known = known();
    work(&mut known);
    known.edits += 1;
    known.version += 1;
}

fn toggle(keys: &mut HashSet<String>, key: String, on: bool) {
    if on {
        keys.insert(key);
    } else {
        keys.remove(&key);
    }
}

pub fn set_listed(item: &Value, on: bool) {
    change(|known| {
        if let Some(keys) = &mut known.listed {
            toggle(keys, media::key(item), on);
        }
        toggle(&mut known.gone, format!("watchlist {}", media::key(item)), !on);
    });
}

pub fn set_rating(item: &Value, rating: Option<u64>) {
    change(|known| {
        let Some(all) = &mut known.ratings else { return };
        match rating {
            Some(rating) => all.insert(media::key(item), rating),
            None => all.remove(&media::key(item)),
        };
    });
}

pub fn set_watched(item: &Value, on: bool) {
    change(|known| {
        let kind = text(item, "kind");
        if let Some(keys) = &mut known.watched {
            toggle(keys, seen_as(item), on);
            if kind == "show" && !on {
                let episodes = format!("{}:", item["id"]);
                keys.retain(|key| !key.starts_with(&episodes));
            }
            if on && matches!(kind, "episode" | "season") {
                keys.insert(format!("show:{}", item["show"]["id"]));
            }
        }
        // The episodes of a whole show or season are only known to Trakt.
        if matches!(kind, "show" | "season") {
            known.read = None;
        }
        toggle(&mut known.gone, format!("history {}", media::key(item)), !on);
    });
}

pub fn set_watching(item: Option<&Value>) {
    change(|known| known.watching = item.map(media::key));
}

/// Takes an entry out of the lists of `source`, or lets it back in.
pub fn set_gone(source: &str, key: &str, on: bool) {
    change(|known| toggle(&mut known.gone, format!("{source} {key}"), on));
}

pub fn gone(source: &str, key: &str) -> bool {
    known().gone.contains(&format!("{source} {key}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn watched_titles_and_changes() {
        let ids = |id: u64| json!({"ids": {"trakt": id}});
        let movies = json!([{"plays": 1, "movie": ids(1)}, {"plays": 0, "movie": ids(2)}, {"plays": 1}, null]);
        let shows = json!([{"plays": 2, "show": ids(7), "seasons": [{"number": 1, "episodes": [{"number": 2, "plays": 1}, {"number": 3, "plays": 0}]}]}]);
        let keys = watched_keys(&movies, &shows);
        let mut names: Vec<_> = keys.iter().cloned().collect();
        names.sort();
        assert_eq!(names, ["7:1:2", "movie:1", "show:7"]);

        let (show, film) = (json!({"kind": "show", "id": 7}), json!({"kind": "movie", "id": 1}));
        let episode = json!({"kind": "episode", "id": 70, "season": 1, "number": 2, "show": {"id": 7}});
        assert_eq!((watched(&film), listed(&film), rating(&film)), (None, None, None));
        known().watched = Some(keys);
        assert_eq!((watched(&film), watched(&episode), watched(&show)), (Some(true), Some(true), Some(true)));
        set_watched(&show, false);
        assert_eq!((watched(&episode), watched(&show), gone("history", "show:7")), (Some(false), Some(false), true));
        set_watched(&episode, true);
        assert_eq!((watched(&episode), watched(&show), watched(&film)), (Some(true), Some(true), Some(true)));
        set_watching(Some(&film));
        assert!(watching(&film) && !watching(&show));
        clear();
        assert_eq!((watched(&film), watching(&film), gone("history", "show:7")), (None, false, false));
    }
}
