//! Flutter Documentation Search: finds classes, members and libraries of api.flutter.dev.
//!
//! The site publishes one index of everything it documents (about 90,000 entries). It is kept
//! compressed in the folder of this extension and in memory while the extension runs.
use crate::kit::{self, array, copy, refresh, text, After, App, Fault, View};
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{cmp::Reverse, io::{Read, Write}, path::{Path, PathBuf}, sync::{Arc, Mutex}, time::{Duration, SystemTime}};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://api.flutter.dev/flutter/";
const FILE: &str = "index.json.gz";
/// The compressed index has 2.6 MB and the plain one 34 MB.
const MOST: usize = 24 * 1024 * 1024;
const MOST_PLAIN: u64 = 160 * 1024 * 1024;
const FRESH: Duration = Duration::from_secs(24 * 3600);
const ROWS: usize = 100;
const PLACES: [(&str, &str, &str); 5] = [
    ("Flutter Documentation", "Guides and tutorials", "https://docs.flutter.dev/"),
    ("API Reference", "All libraries", "https://api.flutter.dev/"),
    ("Install Flutter", "Set up your computer", "https://docs.flutter.dev/install"),
    ("Learning Resources", "Codelabs, samples and videos", "https://docs.flutter.dev/reference/learning-resources"),
    ("Packages", "Search pub.dev", "https://pub.dev/"),
];

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Parent {
    name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Entry {
    name: String,
    qualified_name: String,
    href: String,
    kind: Option<u16>,
    package_rank: i64,
    overridden_depth: i64,
    desc: Option<String>,
    enclosed_by: Option<Parent>,
}

struct Index {
    entries: Vec<Entry>,
    /// When the file was fetched.
    at: SystemTime,
}

static LOADED: Mutex<Option<Arc<Index>>> = Mutex::new(None);

struct Flutter;

fn kind(entry: &Entry) -> &'static str {
    const KINDS: [&str; 23] = [
        "accessor", "constant", "constructor", "class", "dynamic", "enum", "extension", "extension type", "function", "library",
        "method", "mixin", "Never", "package", "parameter", "prefix", "property", "SDK", "topic", "top-level constant",
        "top-level property", "typedef", "type parameter",
    ];
    entry.kind.and_then(|kind| KINDS.get(usize::from(kind))).copied().unwrap_or("")
}

/// Reads the index, compressed or not.
fn parse(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let odd = "The Flutter site sent an index this extension does not know";
    let mut plain = vec![];
    if bytes.starts_with(&[0x1f, 0x8b]) {
        GzDecoder::new(bytes).take(MOST_PLAIN).read_to_end(&mut plain).map_err(|_| "The Flutter index arrived damaged")?;
    }
    let json = if plain.is_empty() { bytes } else { &plain };
    let mut entries: Vec<Entry> = serde_json::from_slice(json).map_err(|_| odd)?;
    entries.retain(|entry| !entry.name.is_empty() && !entry.href.is_empty());
    if entries.is_empty() { Err(odd.into()) } else { Ok(entries) }
}

fn read(path: &Path) -> Option<Index> {
    let at = path.metadata().ok()?.modified().ok()?;
    Some(Index { entries: parse(&std::fs::read(path).ok()?).ok()?, at })
}

fn save(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    temp.write_all(bytes)?;
    temp.persist(path)?;
    Ok(())
}

async fn fetch(path: PathBuf) -> Result<Index, Fault> {
    let request = web::Request::get(format!("{SITE}index.json")).header("Accept-Encoding", "gzip").limit(MOST).timeout(60);
    let body = request.send().await?.success()?.body;
    let work = tokio::task::spawn_blocking(move || {
        let entries = parse(&body)?;
        // Without the file the next start asks the site again, which is no reason to fail.
        let _ = save(&path, &body);
        Ok::<_, String>(Index { entries, at: SystemTime::now() })
    });
    Ok(work.await.map_err(|_| "Reading the index was interrupted")??)
}

/// The index, and why it is an old one. `again` asks the site even when the copy is fresh.
async fn index(ctx: &ExtensionContext, again: bool) -> Result<(Arc<Index>, Option<String>), Fault> {
    let path = ctx.paths.data_dir.join(FILE);
    let mut known = LOADED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if known.is_none() {
        let path = path.clone();
        known = tokio::task::spawn_blocking(move || read(&path)).await.ok().flatten().map(Arc::new);
    }
    let fresh = known.as_ref().is_some_and(|index| index.at.elapsed().is_ok_and(|age| age < FRESH));
    let mut why = None;
    if again || !fresh {
        match (fetch(path).await, &known) {
            (Ok(index), _) => known = Some(Arc::new(index)),
            (Err(fault), Some(_)) => why = Some(fault.message),
            (Err(fault), None) => return Err(fault),
        }
    }
    *LOADED.lock().unwrap_or_else(|e| e.into_inner()) = known.clone();
    Ok((known.ok_or("There is no index")?, why))
}

/// How well an entry fits, smaller is better, or `None` if it does not.
fn fit(entry: &Entry, words: &[String]) -> Option<u8> {
    let (name, full) = (entry.name.to_lowercase(), entry.qualified_name.to_lowercase());
    let [word] = words else {
        // Several words may be anywhere in the full name, such as "container color".
        return words.iter().all(|word| full.contains(word.as_str())).then_some(5);
    };
    let last = name.rsplit('.').next().unwrap_or_default();
    match word.as_str() {
        word if name == word => Some(0),
        word if last == word || full == word => Some(1),
        word if name.starts_with(word) => Some(2),
        word if last.starts_with(word) => Some(3),
        word if name.contains(word) => Some(4),
        word if full.contains(word) => Some(6),
        _ => None,
    }
}

/// Classes and the like before members, because their pages lead to the members.
fn weight(entry: &Entry) -> u8 {
    match kind(entry) {
        "class" | "mixin" | "enum" | "extension type" => 0,
        "library" | "typedef" | "function" | "extension" => 1,
        "constructor" => 3,
        _ => 2,
    }
}

fn search(entries: &[Entry], query: &str) -> Vec<Value> {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_owned).collect();
    let mut found: Vec<(_, &Entry)> = entries
        .iter()
        .filter_map(|entry| {
            let fit = fit(entry, &words)?;
            Some(((fit, weight(entry), entry.package_rank, entry.overridden_depth, entry.name.len(), Reverse(entry.desc.is_some())), entry))
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.qualified_name.cmp(&b.1.qualified_name)));
    found.truncate(ROWS);
    found.into_iter().map(|(_, entry)| {
        let parent = entry.enclosed_by.as_ref().and_then(|parent| parent.name.as_deref()).unwrap_or_default();
        json!({"name": entry.name, "full": entry.qualified_name, "href": entry.href, "kind": kind(entry), "parent": parent,
               "desc": ui::clean_line(entry.desc.as_deref().unwrap_or_default(), 300)})
    }).collect()
}

/// The page of an entry. It never leaves the documentation.
fn page(href: &str) -> Option<String> {
    let url = url::Url::parse(SITE).ok()?.join(href).ok()?;
    url.as_str().starts_with(SITE).then(|| url.into())
}

impl App for Flutter {
    fn home(&self, _command: &str) -> Value {
        json!({"server": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let query = text(screen, "query").trim().to_owned();
        // The same words again mean that the user pressed Refresh.
        let again = screen["asked"] == json!(query);
        let (index, why) = index(ctx, again).await?;
        screen["asked"] = json!(query);
        screen["note"] = json!(why.map(|why| format!("Saved index from {}. {why}", kit::local_time(Some(index.at.into())))));
        let rows = match query.is_empty() {
            true => vec![],
            false => tokio::task::spawn_blocking(move || search(&index.entries, &query)).await.map_err(|_| "The search was interrupted")?,
        };
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let note = screen["note"].as_str().unwrap_or_default();
        let children = if text(screen, "query").trim().is_empty() {
            let place = |(index, (title, subtitle, url)): (usize, &(&str, &str, &str)), view: &mut View| {
                let actions = vec![view.action("Open in Browser", "open", *url), copy(view, "Copy Link", url, "Link copied"), again.clone()];
                let mut row = kit::row(&format!("p{index}"), title, subtitle, vec![], actions);
                row["props"]["icon"] = json!("Globe");
                row
            };
            let rows = PLACES.iter().enumerate().map(|item| place(item, view)).collect();
            vec![ui::section(if note.is_empty() { "Flutter" } else { note }, rows)]
        } else {
            let mut rows = vec![];
            for (index, row) in array(&screen["rows"]).iter().enumerate() {
                let Some(url) = page(text(row, "href")) else { continue };
                let actions = vec![
                    view.action("Open in Browser", "open", url.as_str()),
                    copy(view, "Copy Link", &url, "Link copied"),
                    copy(view, "Copy Name", text(row, "name"), "Name copied"),
                    again.clone(),
                ];
                let subtitle = Some(text(row, "desc")).filter(|desc| !desc.is_empty()).unwrap_or(text(row, "full"));
                let notes = vec![kit::note(text(row, "parent")), kit::tag(text(row, "kind"), "blue")];
                rows.push(kit::row(&format!("r{index}"), text(row, "name"), subtitle, notes, actions));
            }
            if rows.is_empty() {
                vec![ui::empty("List.EmptyView", "Nothing Found", "The Flutter documentation has no entry with these words.", &[again])]
            } else {
                vec![ui::section(if note.is_empty() { "Results" } else { note }, rows)]
            }
        };
        ("Search Documentation".into(), kit::list(children, kit::searched("Search classes, members and libraries", false)))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Flutter, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<Entry> {
        let entry = |name: &str, full: &str, kind: u8, rank: u8| json!({"name": name, "qualifiedName": full, "href": "widgets/x.html", "kind": kind, "packageRank": rank, "desc": "", "enclosedBy": {"name": "widgets", "kind": 9}});
        let all = json!([
            {"__PACKAGE_ORDER__": []},
            entry("DecoratedContainer", "widgets.DecoratedContainer", 3, 0),
            entry("Container.new", "widgets.Container.new", 2, 0),
            entry("container", "vm.container", 16, 50),
            entry("Container", "widgets.Container", 3, 0),
            entry("color", "widgets.Container.color", 16, 0),
            {"name": "Odd", "qualifiedName": "Odd", "href": "Odd/", "kind": 99, "desc": null, "enclosedBy": null},
        ]);
        parse(all.to_string().as_bytes()).unwrap()
    }

    fn found(query: &str) -> Vec<String> {
        search(&entries(), query).iter().map(|row| text(row, "full").to_owned()).collect()
    }

    #[test]
    fn exact_names_and_classes_come_first() {
        assert_eq!(found("Container"), ["widgets.Container", "vm.container", "widgets.Container.new", "widgets.DecoratedContainer", "widgets.Container.color"]);
        assert_eq!(found("container  COLOR"), ["widgets.Container.color"]);
        assert_eq!(found("odd"), ["Odd"]);
        assert!(found("nothing").is_empty());
    }

    #[test]
    fn the_index_may_be_compressed() {
        let mut gzip = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        gzip.write_all(br#"[{"name":"A","qualifiedName":"A","href":"A/"}]"#).unwrap();
        let bytes = gzip.finish().unwrap();
        assert_eq!(parse(&bytes).unwrap().len(), 1);
        assert!(parse(&bytes[..bytes.len() / 2]).is_err());
        for bad in ["", "[]", "{}", "<html>"] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_page_stays_in_the_documentation() {
        assert_eq!(page("widgets/Container-class.html").as_deref(), Some("https://api.flutter.dev/flutter/widgets/Container-class.html"));
        for bad in ["https://example.com/", "//example.com/", "../../x", "javascript:alert(1)"] {
            assert_eq!(page(bad), None, "{bad}");
        }
    }
}
