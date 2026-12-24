//! Reads the database the Evernote desktop app keeps on this computer. It is opened read-only
//! and nothing leaves the machine.
use crate::shared::{self, ACTION, DISPOSE, RUN, SEARCH};
use rusqlite::{types::Value as Cell, Connection, OpenFlags, Row};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

#[cfg(not(feature = "fixture-network"))]
const FOLDER: &str = "conduit-storage/https%3A%2F%2Fwww.evernote.com";
const DOWNLOAD: &str = "https://evernote.com/download";
const MOST: usize = 60;

const NOTES: &str = "SELECT n.id, n.label, n.snippet, n.source_URL, n.owner, n.shardId, n.updated, nb.label, NULL \
    FROM Nodes_Note n LEFT JOIN Nodes_Notebook nb ON nb.id = n.parent_Notebook_id \
    WHERE n.deleted IS NULL ORDER BY n.updated DESC";
const TASKS: &str = "SELECT n.id, t.label, NULL, n.source_URL, n.owner, n.shardId, t.updated, n.label, t.dueDate \
    FROM Nodes_Task t LEFT JOIN Nodes_Note n ON n.id = t.parent_Note_id \
    WHERE t.status IS NOT 'completed' ORDER BY t.updated DESC";

enum Trouble {
    Missing,
    Unreadable,
}

struct Entry {
    title: String,
    snippet: String,
    source: String,
    /// The notebook of a note, or the note of a task.
    place: String,
    link: Option<String>,
    updated: Value,
    due: Value,
}

/// Tests never look at a real Evernote library.
#[cfg(feature = "fixture-network")]
fn folders() -> Vec<PathBuf> {
    std::env::var("TEZBAR_W14_EVERNOTE").ok().map(PathBuf::from).into_iter().collect()
}

#[cfg(all(not(feature = "fixture-network"), target_os = "macos"))]
fn folders() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else { return vec![] };
    let support = "Library/Application Support/Evernote";
    vec![home.join("Library/Containers/com.evernote.Evernote/Data").join(support).join(FOLDER), home.join(support).join(FOLDER)]
}

#[cfg(all(not(feature = "fixture-network"), not(target_os = "macos")))]
fn folders() -> Vec<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("Evernote").join(FOLDER)).into_iter().collect()
}

/// With several accounts there are several files; the one used last is the current account.
fn database() -> Option<PathBuf> {
    folders()
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with("+RemoteGraph.sql"))
        .max_by_key(|entry| entry.metadata().and_then(|data| data.modified()).ok())
        .map(|entry| entry.path())
}

fn cell(row: &Row, index: usize) -> String {
    match row.get::<_, Cell>(index) {
        Ok(Cell::Text(text)) => text,
        Ok(Cell::Integer(number)) => number.to_string(),
        Ok(Cell::Real(number)) => format!("{number:.0}"),
        _ => String::new(),
    }
}

fn number(row: &Row, index: usize) -> Value {
    cell(row, index).parse::<i64>().map_or(Value::Null, |n| json!(n))
}

/// `evernote:///view/<account>/<shard>/<note>/<note>`, if all three parts are plain ids.
fn link(owner: &str, shard: &str, id: &str) -> Option<String> {
    let safe = !owner.is_empty() && owner.bytes().all(|b| b.is_ascii_digit()) && shared::plain_id(shard) && shared::plain_id(id);
    safe.then(|| format!("evernote:///view/{owner}/{shard}/{id}/{id}"))
}

fn read(path: &Path, sql: &str, query: &str) -> rusqlite::Result<Vec<Entry>> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    db.busy_timeout(Duration::from_secs(2))?;
    let mut statement = db.prepare(sql)?;
    let mut rows = statement.query([])?;
    let mut found = vec![];
    // SQLite ignores the case of Latin letters only, so the search happens here.
    while let Some(row) = rows.next()? {
        let (title, snippet, place) = (cell(row, 1), cell(row, 2), cell(row, 7));
        if !shared::matches(query, &[&title, &snippet, &place]) {
            continue;
        }
        found.push(Entry {
            title,
            snippet,
            place,
            source: cell(row, 3),
            link: link(&cell(row, 4), &cell(row, 5), &cell(row, 0)),
            updated: number(row, 6),
            due: number(row, 8),
        });
        if found.len() == MOST {
            break;
        }
    }
    Ok(found)
}

async fn load(sql: &'static str, query: String) -> Result<Vec<Entry>, Trouble> {
    tokio::task::spawn_blocking(move || {
        let path = database().ok_or(Trouble::Missing)?;
        read(&path, sql, &query).map_err(|_| Trouble::Unreadable)
    })
    .await
    .unwrap_or(Err(Trouble::Unreadable))
}

fn row(view: &mut View, index: usize, entry: &Entry, tasks: bool) -> Value {
    let mut ids = vec![];
    if let Some(link) = &entry.link {
        ids.push(view.action("Open in Evernote", "evernote", link.as_str()));
    }
    if let Some(source) = tezbar_port_kit::web::safe_link(&entry.source) {
        ids.push(view.action("Open Source", "open", source));
    }
    if let Some(link) = &entry.link {
        ids.push(view.action("Copy Link", "copy", link.as_str()));
    }
    let title = shared::line_or(&entry.title, 200, "Untitled");
    ids.push(view.action("Copy Title", "copy", title.as_str()));
    ids.push(view.action("Refresh", "refresh", Value::Null));
    let accessory = match (tasks, shared::day_text(&entry.due)) {
        (true, due) if !due.is_empty() => format!("Due {due}"),
        (true, _) => String::new(),
        _ => shared::day_text(&entry.updated),
    };
    let place = shared::line_or(&entry.place, 80, "");
    let snippet = shared::line_or(&entry.snippet, 120, "");
    let subtitle = [place, snippet].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    ui::list_item(&format!("entry-{index}"), &title, &subtitle, Some(&accessory), ids)
}

async fn render(command: &str, state: &mut Value) -> Value {
    let tasks = command == "search-tasks";
    let (title, what, sql) = if tasks { ("Open Tasks", "tasks", TASKS) } else { ("Evernote Notes", "notes", NOTES) };
    let query = ui::text(state, "query").trim().to_owned();
    let mut view = View::default();
    let rows = match load(sql, query.clone()).await {
        Ok(found) if found.is_empty() => {
            let refresh = view.action("Refresh", "refresh", Value::Null);
            let (head, text) = if query.is_empty() {
                (format!("No {what} yet"), "Evernote has nothing to show on this computer.")
            } else {
                ("Nothing found".into(), "Try fewer or other words.")
            };
            vec![ui::empty("List.EmptyView", &head, text, &[refresh])]
        }
        Ok(found) => {
            let rows = found.iter().enumerate().map(|(index, entry)| row(&mut view, index, entry, tasks)).collect();
            vec![ui::section(if query.is_empty() { "Recently Changed" } else { "Results" }, rows)]
        }
        Err(Trouble::Missing) => {
            let ids = [view.action("Download Evernote", "open", DOWNLOAD), view.action("Refresh", "refresh", Value::Null)];
            let text = "Install the Evernote desktop app, sign in and let it load your notes. Then press Refresh.";
            vec![ui::empty("List.EmptyView", "No Evernote notes on this computer", text, &ids)]
        }
        Err(Trouble::Unreadable) => {
            let refresh = view.action("Refresh", "refresh", Value::Null);
            let text = "The Evernote app may be updating its notes, or a new version may store them differently. Press Refresh to try again.";
            vec![ui::empty("List.EmptyView", "The Evernote database could not be read", text, &[refresh])]
        }
    };
    let props = json!({"searchBarPlaceholder": format!("Search {what}"), "__hasServerSearch": true, "filtering": false});
    view.finish(state, title, shared::list(props, rows))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        DISPOSE => return Ok(sdk::unchanged()),
        RUN => *state = json!({"query": ""}),
        SEARCH => state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500)),
        ACTION => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if verb == "evernote" {
                    return shared::open_app(ctx, data.as_str().unwrap_or_default(), "Evernote").await;
                }
                if let Some(done) = shared::common(ctx, &verb, &data).await {
                    return done;
                }
            }
        }
        _ => {}
    }
    Ok(render(command, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_take_plain_ids_only() {
        assert_eq!(link("12", "s1", "a-b").as_deref(), Some("evernote:///view/12/s1/a-b/a-b"));
        for (owner, shard, id) in [("", "s1", "a"), ("1", "", "a"), ("1", "s1", "a/../b"), ("x", "s1", "a"), ("1", "s 1", "a")] {
            assert!(link(owner, shard, id).is_none());
        }
    }

    #[test]
    fn a_foreign_file_is_an_error_and_not_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x+RemoteGraph.sql");
        std::fs::write(&path, "not a database at all, just text that is long enough".repeat(20)).unwrap();
        assert!(read(&path, NOTES, "").is_err());
        assert!(read(&dir.path().join("missing"), NOTES, "").is_err());
    }
}
