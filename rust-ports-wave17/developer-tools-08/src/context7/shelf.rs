//! The libraries, their documentation and the snippets that the user keeps on this computer.
use super::api;
use crate::kit::{self, array, text, Fault};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};

pub const LIBRARIES: &str = "libraries";
pub const SNIPPETS: &str = "snippets";
/// Nobody scrolls to the end of more matches than this.
pub const MATCHES: usize = 200;

/// The file with the documentation of a library. It also holds the id, so two libraries with the
/// same number can never show each other's documentation.
fn file(id: &str) -> String {
    let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
    format!("docs-{hash:016x}")
}

/// The documentation kept for a library and when it was fetched.
pub async fn cached(ctx: &ExtensionContext, id: &str) -> Option<(Vec<Value>, i64)> {
    // This is only a copy. If it cannot be read, it is fetched again.
    let kept = sdk::read_store(ctx, &file(id)).await.ok()?;
    (kept["id"] == id).then(|| (array(&kept["snippets"]).to_vec(), kept["at"].as_i64().unwrap_or_default()))
}

pub async fn keep(ctx: &ExtensionContext, id: &str, snippets: &[Value]) -> Result<i64, String> {
    let at = kit::now();
    let copy = json!({"id": id, "at": at, "snippets": snippets});
    sdk::update_store(ctx, &file(id), move |kept| {
        *kept = copy;
        Ok(())
    })
    .await?;
    edit(ctx, id, move |row| {
        row.insert("cachedAt".into(), json!(at));
    })
    .await?;
    Ok(at)
}

/// Documentation from this computer for a saved library, else from Context7.
pub async fn documentation(ctx: &ExtensionContext, payload: &Value, id: &str, saved: bool, again: bool) -> Result<(Vec<Value>, Option<i64>), Fault> {
    if saved && !again {
        if let Some((snippets, at)) = cached(ctx, id).await {
            return Ok((snippets, Some(at)));
        }
    }
    let snippets = api::browse(payload, id).await?;
    let at = if saved { Some(keep(ctx, id, &snippets).await?) } else { None };
    Ok((snippets, at))
}

async fn edit(ctx: &ExtensionContext, id: &str, change: impl FnOnce(&mut serde_json::Map<String, Value>) + Send + 'static) -> Result<(), String> {
    let id = id.to_owned();
    kit::change(ctx, LIBRARIES, move |rows| {
        if let Some(row) = rows.iter_mut().find(|row| row["id"] == id.as_str()).and_then(Value::as_object_mut) {
            change(row);
        }
        Ok(())
    })
    .await
}

pub async fn add_library(ctx: &ExtensionContext, library: &Value) -> Result<(), String> {
    let mut row = json!({"addedAt": kit::now()});
    for field in ["id", "name", "trustScore", "totalSnippets", "stars", "updated"] {
        if !library[field].is_null() {
            row[field] = library[field].clone();
        }
    }
    kit::change(ctx, LIBRARIES, move |rows| {
        if !rows.iter().any(|known| known["id"] == row["id"]) {
            rows.push(row);
        }
        Ok(())
    })
    .await
}

/// Forgets libraries and their documentation. The snippets of the user stay.
pub async fn remove_libraries(ctx: &ExtensionContext, ids: Vec<String>) -> Result<(), String> {
    let gone = ids.clone();
    kit::change(ctx, LIBRARIES, move |rows| {
        rows.retain(|row| !gone.iter().any(|id| row["id"] == id.as_str()));
        Ok(())
    })
    .await?;
    let folders: Vec<_> = ids.iter().map(|id| ctx.paths.data_dir.join(file(id))).collect();
    tokio::task::spawn_blocking(move || {
        for folder in folders.iter().filter(|folder| folder.exists()) {
            std::fs::remove_dir_all(folder).map_err(|error| format!("The saved documentation could not be deleted: {error}"))?;
        }
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Counts a visit for the smart order.
pub async fn visit(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    edit(ctx, id, kit::visited).await
}

fn number(row: &Value, field: &str) -> f64 {
    row[field].as_f64().unwrap_or_default()
}

/// Sorts libraries. Equal ones keep the order they came in.
pub fn sort(rows: &mut [Value], by: &str) {
    let now = kit::now();
    let largest_first = |rows: &mut [Value], value: &dyn Fn(&Value) -> f64| rows.sort_by(|a, b| value(b).total_cmp(&value(a)));
    match by {
        "frecency" => largest_first(rows, &|row| kit::frecency(row, now)),
        "alphabetical" => rows.sort_by_key(|row| text(row, "name").to_lowercase()),
        "recent" => largest_first(rows, &|row| number(row, "addedAt")),
        "trustScore" => largest_first(rows, &|row| number(row, "trustScore")),
        "snippets" => largest_first(rows, &|row| number(row, "totalSnippets")),
        "updated" => largest_first(rows, &|row| number(row, "updated")),
        // Context7 reports -1 for a source that is not on GitHub.
        "popularity" => largest_first(rows, &|row| number(row, "stars").max(0.0)),
        _ => {}
    }
}

/// Whether the title, the library or the text of a snippet contains the whole query.
pub fn holds(snippet: &Value, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty() || ["title", "libraryName", "content"].iter().any(|field| text(snippet, field).to_lowercase().contains(&query))
}

/// The documentation of all saved libraries, searched, and the number of libraries that have none.
pub async fn everywhere(ctx: &ExtensionContext, libraries: &[Value], query: &str) -> (Vec<Value>, usize, usize) {
    let (mut found, mut total, mut missing) = (vec![], 0, 0);
    for library in libraries {
        let Some((snippets, _)) = cached(ctx, text(library, "id")).await else {
            missing += 1;
            continue;
        };
        total += snippets.len();
        for mut snippet in snippets {
            if found.len() >= MATCHES {
                break;
            }
            if let Some(fields) = snippet.as_object_mut() {
                fields.insert("libraryId".into(), library["id"].clone());
                fields.insert("libraryName".into(), library["name"].clone());
            }
            if holds(&snippet, query) {
                found.push(snippet);
            }
        }
    }
    (found, total, missing)
}

/// What makes a snippet the same one: where it comes from, else its title in its library.
pub fn key(snippet: &Value, library: &str) -> String {
    match text(snippet, "source") {
        "" => format!("{library}#{}", text(snippet, "title")),
        source => source.to_owned(),
    }
}

pub async fn add_snippet(ctx: &ExtensionContext, snippet: &Value, id: &str, name: &str) -> Result<(), String> {
    let mut row = json!({"key": key(snippet, id), "libraryId": id, "libraryName": name, "savedAt": kit::now()});
    for field in ["title", "subtitle", "content", "source", "kind"] {
        row[field] = snippet[field].clone();
    }
    kit::change(ctx, SNIPPETS, move |rows| {
        if !rows.iter().any(|known| known["key"] == row["key"]) {
            rows.push(row);
        }
        Ok(())
    })
    .await
}

pub async fn remove_snippet(ctx: &ExtensionContext, key: String) -> Result<(), String> {
    kit::change(ctx, SNIPPETS, move |rows| {
        rows.retain(|row| row["key"] != key.as_str());
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(rows: &[Value]) -> String {
        rows.iter().map(|row| text(row, "name")).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn libraries_are_sorted() {
        let day = 86_400_000;
        let mut rows = vec![
            json!({"name": "b", "stars": -1, "trustScore": 9.5, "updated": 5, "score": 2.0, "visitedAt": kit::now() - 40 * day}),
            json!({"name": "A", "stars": 0, "totalSnippets": 7, "addedAt": 3, "score": 1.0, "visitedAt": kit::now()}),
            json!({"name": "ж", "stars": 10, "updated": 9, "addedAt": 9}),
        ];
        for (by, expected) in [("popularity", "ж b A"), ("alphabetical", "A b ж"), ("trustScore", "b A ж"), ("snippets", "A b ж"), ("updated", "ж b A"), ("recent", "ж A b"), ("frecency", "A b ж")] {
            sort(&mut rows, "alphabetical");
            if by == "popularity" {
                rows.reverse();
            }
            sort(&mut rows, by);
            assert_eq!(names(&rows), expected, "{by}");
        }
    }

    #[test]
    fn snippets_match_the_whole_query() {
        let snippet = json!({"title": "Basic Example", "content": "Привет, мир 🚀"});
        assert!(["", " basic EX", "МИР 🚀"].iter().all(|query| holds(&snippet, query)));
        assert!(!holds(&snippet, "example basic"));
        assert_eq!([key(&snippet, "/a/b"), key(&json!({"source": "x"}), "/a/b")], ["/a/b#Basic Example", "x"]);
    }

    #[test]
    fn files_have_safe_names() {
        assert_ne!(file("/a/b"), file("/a/c"));
        assert!(file("/ж/🚀").bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    }
}
