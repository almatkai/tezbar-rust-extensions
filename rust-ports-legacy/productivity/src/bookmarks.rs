use super::{effect, empty, node, row, text, List, ACTION, REFRESH, RUN};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use url::Url;

const TITLE: &str = "Search Browser Bookmarks";
const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_BOOKMARKS: usize = 40_000;

#[derive(Clone, Deserialize, Serialize)]
struct Bookmark {
    title: String,
    link: String,
    folder: Vec<String>,
    source: String,
}

fn add(items: &mut Vec<Bookmark>, title: &str, link: &str, folder: &[String], source: &str) {
    if items.len() >= MAX_BOOKMARKS || link.len() > 8192 {
        return;
    }
    let Ok(url) = Url::parse(link) else { return };
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return;
    }
    let title = if title.trim().is_empty() {
        link
    } else {
        title.trim()
    };
    items.push(Bookmark {
        title: title.chars().take(512).collect(),
        link: url.into(),
        folder: folder.to_vec(),
        source: source.into(),
    });
}

fn chromium(entry: &Value, folder: &mut Vec<String>, source: &str, items: &mut Vec<Bookmark>) {
    if folder.len() >= 64 || items.len() >= MAX_BOOKMARKS {
        return;
    }
    let name = text(entry, "name");
    if entry["type"] == "url" {
        add(items, name, text(entry, "url"), folder, source);
    } else if let Some(children) = entry["children"].as_array() {
        folder.push(name.chars().take(128).collect());
        for child in children {
            chromium(child, folder, source, items);
        }
        folder.pop();
    }
}

fn safari(entry: &plist::Value, folder: &mut Vec<String>, source: &str, items: &mut Vec<Bookmark>) {
    if folder.len() >= 64 || items.len() >= MAX_BOOKMARKS {
        return;
    }
    let Some(entry) = entry.as_dictionary() else {
        return;
    };
    let string = |key| {
        entry
            .get(key)
            .and_then(plist::Value::as_string)
            .unwrap_or_default()
    };
    if let Some(link) = entry.get("URLString").and_then(plist::Value::as_string) {
        let title = entry
            .get("URIDictionary")
            .and_then(plist::Value::as_dictionary)
            .and_then(|data| data.get("title"))
            .and_then(plist::Value::as_string)
            .unwrap_or_else(|| string("Title"));
        add(items, title, link, folder, source);
    } else if let Some(children) = entry.get("Children").and_then(plist::Value::as_array) {
        let title = string("Title");
        if !title.is_empty() {
            folder.push(title.chars().take(128).collect());
        }
        for child in children {
            safari(child, folder, source, items);
        }
        if !title.is_empty() {
            folder.pop();
        }
    }
}

fn firefox(
    path: &Path,
    source: &str,
    items: &mut Vec<Bookmark>,
) -> Result<(), Box<dyn std::error::Error>> {
    // SQLite can need WAL sidecars. Work on a disposable copy to keep the source read-only.
    let scratch = tempfile::tempdir()?;
    let snapshot = scratch.path().join("places.sqlite");
    fs::copy(path, &snapshot)?;
    let wal = path.with_file_name("places.sqlite-wal");
    if wal.is_file() {
        if fs::metadata(&wal)?.len() > MAX_BYTES {
            return Err("Firefox WAL exceeds the size limit".into());
        }
        fs::copy(wal, scratch.path().join("places.sqlite-wal"))?;
    }
    let db = Connection::open_with_flags(snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let folders = db
        .prepare(
            "SELECT id, parent, COALESCE(title, '') FROM moz_bookmarks WHERE type = 2 LIMIT 40000",
        )?
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                (r.get::<_, i64>(1)?, r.get::<_, String>(2)?),
            ))
        })?
        .collect::<Result<std::collections::HashMap<_, _>, _>>()?;
    let mut statement = db.prepare(
        "SELECT COALESCE(b.title, p.title, ''), p.url, b.parent FROM moz_bookmarks b
         JOIN moz_places p ON p.id = b.fk WHERE b.type = 1 ORDER BY b.position LIMIT 40000",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let mut parent: i64 = row.get(2)?;
        let mut parts = Vec::new();
        let mut visited = HashSet::new();
        while let Some((next, title)) = folders.get(&parent) {
            if visited.len() == 64 || !visited.insert(parent) {
                break;
            }
            if !title.is_empty() {
                parts.push(title.chars().take(128).collect());
            }
            parent = *next;
        }
        parts.reverse();
        add(
            items,
            &row.get::<_, String>(0)?,
            &row.get::<_, String>(1)?,
            &parts,
            source,
        );
    }
    Ok(())
}

fn html(
    path: &Path,
    source: &str,
    items: &mut Vec<Bookmark>,
) -> Result<(), Box<dyn std::error::Error>> {
    use scraper::{Html, Selector};
    let document = Html::parse_document(&fs::read_to_string(path)?);
    let links = Selector::parse("a[href]").expect("fixed CSS selector");
    for anchor in document.select(&links) {
        let title: String = anchor.text().collect();
        if let Some(link) = anchor.value().attr("href") {
            add(items, &title, link, &[], source);
        }
    }
    Ok(())
}

fn read_source(path: &Path, items: &mut Vec<Bookmark>) -> Result<(), Box<dyn std::error::Error>> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err("Expected a bookmark file under 128 MiB".into());
    }
    let filename = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    let source = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|value| value.to_str())
        .unwrap_or(filename);
    match filename.to_ascii_lowercase().as_str() {
        "places.sqlite" => firefox(path, source, items)?,
        "bookmarks.plist" => safari(&plist::Value::from_file(path)?, &mut vec![], source, items),
        name if name.ends_with(".html") || name.ends_with(".htm") => html(path, source, items)?,
        _ => {
            let data: Value = serde_json::from_reader(fs::File::open(path)?)?;
            let roots = data["roots"]
                .as_object()
                .ok_or("Expected Chromium bookmark roots")?;
            for root in roots.values() {
                chromium(root, &mut vec![], source, items);
            }
        }
    }
    Ok(())
}

fn source_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "bookmarks" | "bookmarks.plist" | "places.sqlite"
            )
        })
}

fn load(configured: &str) -> (Vec<Bookmark>, Vec<String>) {
    let mut files = BTreeSet::new();
    let mut errors = Vec::new();
    for entry in configured
        .split('|')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .take(32)
    {
        let path = PathBuf::from(entry);
        if !path.is_absolute() {
            errors.push("Use an absolute bookmark path".into());
            continue;
        }
        if !path.is_dir() {
            files.insert(path);
            continue;
        }
        // A configured browser root can contain multiple profiles. Never scan unrelated descendants.
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(err) => {
                errors.push(format!("{}: {err}", path.display()));
                continue;
            }
        };
        let mut directories = vec![path];
        directories.extend(entries.take(256).flatten().filter_map(|entry| {
            entry
                .file_type()
                .ok()
                .filter(|kind| kind.is_dir())
                .map(|_| entry.path())
        }));
        for directory in directories {
            if let Ok(entries) = fs::read_dir(directory) {
                files.extend(entries.take(256).flatten().filter_map(|entry| {
                    let file = entry.path();
                    (source_file(&file) && entry.file_type().is_ok_and(|kind| kind.is_file()))
                        .then_some(file)
                }));
            }
        }
    }
    let mut items = Vec::new();
    for file in files.into_iter().take(128) {
        if let Err(err) = read_source(&file, &mut items) {
            errors.push(format!("{}: {err}", file.display()));
        }
        if items.len() >= MAX_BOOKMARKS {
            break;
        }
    }
    let mut seen = HashSet::new();
    items.retain(|item| seen.insert((item.source.clone(), item.folder.clone(), item.link.clone())));
    (items, errors)
}

fn score(query: &str, item: &Bookmark, threshold: f64) -> Option<f64> {
    let name = item.title.to_lowercase();
    let fields = format!(
        "{name} {} {} {}",
        item.link.to_lowercase(),
        item.folder.join(" ").to_lowercase(),
        item.source.to_lowercase()
    );
    if name.starts_with(query) {
        return Some(4.0);
    }
    if name.contains(query) {
        return Some(3.0);
    }
    if query.split_whitespace().all(|word| fields.contains(word)) {
        return Some(2.0);
    }
    if query.chars().count() < 3 {
        return None;
    }
    let fuzzy = name
        .split_whitespace()
        .chain(std::iter::once(name.as_str()))
        .map(|part| strsim::normalized_levenshtein(query, part))
        .fold(0.0, f64::max);
    (fuzzy >= threshold).then_some(fuzzy)
}

fn render(state: &mut Value) -> CoreResult {
    let prefs = &state["prefs"];
    let query = text(state, "query").trim().to_lowercase();
    let selected: Vec<String> = serde_json::from_value(state["folder"].clone()).unwrap_or_default();
    let all: Vec<Bookmark> = serde_json::from_value(state["bookmarks"].clone()).unwrap_or_default();
    let threshold = 1.0
        - match text(prefs, "searchStrictness") {
            "0.2" => 0.2,
            "0.3" => 0.3,
            _ => 0.4,
        };
    let mut visible = Vec::new();
    let mut folders = BTreeSet::new();
    for item in &all {
        if !item.folder.starts_with(&selected) {
            continue;
        }
        if query.is_empty() {
            if let Some(folder) = item.folder.get(selected.len()) {
                folders.insert(folder);
                continue;
            }
        }
        if let Some(score) = score(&query, item, threshold) {
            visible.push((score, item));
        }
    }
    visible.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.title.to_lowercase().cmp(&b.1.title.to_lowercase()))
    });
    let mut view = List::default();
    let reload = view.action("Reload Bookmarks", "Action", json!({"op":"reload"}));
    let settings = view.action(
        "Open Extension Preferences",
        "Action",
        json!({"op":"settings"}),
    );
    let mut children = Vec::new();
    if !selected.is_empty() {
        let id = view.action(
            "Go to Parent Folder",
            "Action",
            json!({"op":"folder","path":selected[..selected.len()-1]}),
        );
        children.push(row(
            "parent",
            "Parent Folder",
            &selected.join(" / "),
            vec![id],
        ));
    }
    for (index, folder) in folders.into_iter().take(100).enumerate() {
        let mut path = selected.clone();
        path.push(folder.to_owned());
        let open = view.action(
            "Browse Folder",
            "Action",
            json!({"op":"folder","path":path}),
        );
        children.push(row(
            format!("folder-{index}"),
            folder,
            "Bookmark folder",
            vec![open, reload.clone()],
        ));
    }
    for (index, (_, item)) in visible.into_iter().take(100).enumerate() {
        let open = view.action(
            "Open Bookmark",
            "Action.OpenInBrowser",
            json!({"op":"open","item":item}),
        );
        let copy = view.action(
            "Copy Link",
            "Action.CopyToClipboard",
            json!({"op":"copy","item":item}),
        );
        let mut modifiers = vec!["cmd"];
        if text(prefs, "copyLinkShortcut") == "cmd-opt-c" {
            modifiers.push("opt");
        }
        view.actions.last_mut().expect("copy action")["shortcut"] =
            json!({"key":"c","modifiers":modifiers});
        let quick = view.action(
            "Create Quick Link",
            "Action",
            json!({"op":"quicklink","item":item}),
        );
        let domain = Url::parse(&item.link)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_default();
        let subtitle = if prefs["showDomain"] != false {
            format!("{domain} · {}", item.source)
        } else {
            item.source.clone()
        };
        children.push(row(
            format!("bookmark-{index}"),
            &item.title,
            &subtitle,
            vec![open, copy, quick, reload.clone(), settings.clone()],
        ));
    }
    let errors = state["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    children.extend(errors.take(4).enumerate().map(|(index, error)| {
        row(
            format!("error-{index}"),
            "Could Not Read Bookmark Source",
            error,
            vec![reload.clone(), settings.clone()],
        )
    }));
    if children.is_empty() {
        if text(prefs, "bookmarkSources").trim().is_empty() {
            children.push(row(
                "setup",
                "Choose Bookmark Sources",
                "Set bookmark file or profile paths in preferences.",
                vec![settings],
            ));
        } else {
            children.push(empty(
                "No Matching Bookmarks",
                "Search by title, URL, folder, or source.",
            ));
            children.push(node(
                "List.Item",
                json!({"id":"reload","title":"Reload Bookmarks","actionIds":[reload,settings]}),
                vec![],
            ));
        }
    }
    Ok(view.finish(state, TITLE, children))
}

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    state: &mut Value,
    route: Value,
) -> CoreResult {
    let action = text(&route, "op");
    if matches!(operation, RUN | REFRESH) || action == "reload" {
        let paths = text(&state["prefs"], "bookmarkSources").to_owned();
        let (bookmarks, errors) = tokio::task::spawn_blocking(move || load(&paths))
            .await
            .map_err(|err| err.to_string())?;
        state["bookmarks"] = json!(bookmarks);
        state["errors"] = json!(errors);
        state["folder"] = json!([]);
    }
    if operation == ACTION {
        let item = &route["item"];
        match action {
            "folder" => {
                state["folder"] = route["path"].clone();
                state["query"] = json!("");
            }
            "settings" => {
                effect(
                    ctx,
                    "host.settings.open",
                    json!({"extensionId":"com.tezbar.native.browser-bookmarks"}),
                )
                .await?;
                return Ok(sdk::unchanged());
            }
            "open" => {
                let prefs = &state["prefs"];
                let browser = text(prefs, "browserPath");
                if prefs["openBookmarkBrowser"] != false && Path::new(browser).is_absolute() {
                    effect(
                        ctx,
                        "host.shell.openWithApp",
                        json!({"path":item["link"],"appPath":browser}),
                    )
                    .await?;
                } else {
                    effect(ctx, "host.shell.open", json!({"target":item["link"]})).await?;
                }
                return Ok(sdk::unchanged());
            }
            "copy" => {
                effect(ctx, "host.clipboard.write", json!({"text":item["link"]})).await?;
                return Ok(sdk::unchanged());
            }
            "quicklink" => {
                effect(
                    ctx,
                    "host.quicklinks.create",
                    json!({"name":item["title"],"link":item["link"]}),
                )
                .await?;
                return Ok(sdk::unchanged());
            }
            _ => {}
        }
    }
    render(state)
}
