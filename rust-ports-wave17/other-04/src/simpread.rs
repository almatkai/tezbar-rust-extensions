//! SimpRead: the articles that SimpRead keeps in the user's own `simpread_config.json`.
//!
//! The file is only read, and only after its size was checked. "Open Local File" goes to the
//! server that SimpRead Sync runs on this computer.
use crate::kit::{self, After, App, Fault, Row, View};
use crate::{markup, places};
use serde_json::{json, Value};
use std::{fs::File, io::Read, path::Path};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// A list with years of articles and notes stays far below this.
const LARGEST: u64 = 64 * 1024 * 1024;
const MOST: usize = 20_000;

fn read(path: &Path) -> Result<Vec<Value>, Fault> {
    let place = places::short(path);
    if !path.is_absolute() {
        return Err(Fault::setup("Choose the SimpRead File", "Enter the whole path of simpread_config.json in the extension settings."));
    }
    let missing = |_| Fault::setup("File Not Found", format!("{place} could not be read. Check the path of simpread_config.json in the extension settings."));
    let file = File::open(path).map_err(missing)?;
    if !file.metadata().is_ok_and(|about| about.is_file()) {
        return Err(Fault::setup("Not a File", format!("{place} is not a file. Enter the path of simpread_config.json itself.")));
    }
    let mut raw = vec![];
    file.take(LARGEST + 1).read_to_end(&mut raw).map_err(missing)?;
    if raw.len() as u64 > LARGEST {
        return Err(Fault::titled("File Too Large", format!("{place} is larger than 64 MB.")));
    }
    // Some editors put a byte order mark in front.
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    let mut config: Value = serde_json::from_slice(raw).map_err(|_| Fault::setup("Not a SimpRead File", format!("{place} holds no valid JSON.")))?;
    match config.get_mut("unrdist").map(Value::take) {
        Some(Value::Array(mut articles)) => {
            articles.truncate(MOST);
            Ok(articles)
        }
        _ => Err(Fault::setup("Not a SimpRead File", format!("{place} holds no list of articles."))),
    }
}

fn hashtags(tags: &Value) -> String {
    let tags: Vec<String> = kit::array(tags).iter().map(kit::show).filter(|tag| !tag.is_empty()).map(|tag| ui::escape_markdown(&format!("#{tag}"))).collect();
    tags.join(" ")
}

fn quote(text: &Value) -> String {
    let lines: Vec<String> = text.as_str().unwrap_or_default().trim().lines().map(|line| format!("> {}", ui::escape_markdown(line))).collect();
    lines.join("\n")
}

/// Characters as they are, in a block that its own backticks cannot close.
fn code(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{}\n{fence}", ui::bounded(text.trim(), 20_000))
}

fn note(annotation: &Value) -> String {
    let text = kit::text(annotation, "text");
    let content = match kit::text(annotation, "type") {
        "paragraph" => markup::markdown(kit::text(annotation, "html")),
        "img" => kit::picture(text),
        "code" => code(text),
        _ => String::new(),
    };
    let at = annotation["id"].as_i64().map(|at| kit::local(at, "%Y/%m-%d %H:%M:%S")).filter(|at| !at.is_empty()).map(|at| format!("> {}", ui::escape_markdown(&at)));
    let parts = [content, quote(&annotation["note"]), hashtags(&annotation["tags"]), at.unwrap_or_default()];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
}

fn page(article: &Value) -> String {
    let url = kit::text(article, "url");
    let host = url::Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned));
    let origin = host.map_or_else(|| kit::md(&article["url"]), |host| kit::md_link(&host, url));
    let mut parts = vec![
        format!("# {}", kit::md(&article["title"])),
        format!("> Origin url {origin} at {}", kit::md(&article["create"])),
        quote(&article["desc"]),
        quote(&article["note"]),
        hashtags(&article["tags"]),
    ];
    let notes: Vec<String> = kit::array(&article["annotations"]).iter().take(1000).map(note).filter(|note| !note.is_empty()).collect();
    parts.push(notes.join("\n\n***\n\n"));
    parts.retain(|part| !part.is_empty());
    parts.join("\n\n")
}

/// Only the row; the notes are read again when somebody opens them.
fn summary((place, article): (usize, &Value)) -> Value {
    let mut icon = kit::text(article, "favicon").to_owned();
    if icon.starts_with("//res.wx.qq.com") {
        icon.insert_str(0, "https:");
    }
    let url = ui::bounded(kit::text(article, "url"), 4096);
    json!({"place": place, "idx": kit::show(&article["idx"]), "title": kit::show(&article["title"]), "desc": kit::show(&article["desc"]), "url": url, "icon": ui::bounded(&icon, 1000)})
}

fn local_page(idx: &str) -> Option<String> {
    (!idx.is_empty() && idx.len() <= 20 && idx.bytes().all(|b| b.is_ascii_digit())).then(|| format!("http://localhost:7026/reading/{idx}"))
}

struct SimpRead;

impl App for SimpRead {
    fn home(&self, _: &str, payload: &Value) -> Value {
        json!({"search": "here", "query": ui::clean_line(kit::text(payload, "searchText"), 300)})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let Some(path) = kit::setting(payload, "path").map(places::expand) else {
            return Err(Fault::setup("Choose the SimpRead File", "Enter the path of your simpread_config.json in the extension settings."));
        };
        let wanted = (screen["kind"] == "article").then(|| (screen["place"].as_u64(), kit::text(screen, "url").to_owned()));
        let found = kit::blocking(move || {
            let articles = read(&path)?;
            let Some((place, url)) = wanted else {
                return Ok(json!(articles.iter().enumerate().map(summary).collect::<Vec<_>>()));
            };
            // The file may have changed since the list was made.
            let there = place.and_then(|place| articles.get(usize::try_from(place).ok()?)).filter(|article| article["url"] == url);
            let article = there.or_else(|| articles.iter().find(|article| article["url"] == url));
            article.map(|article| json!(page(article))).ok_or_else(|| Fault::titled("Article Not Found", "SimpRead no longer has this article."))
        });
        screen["found"] = found.await?;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "article" {
            let actions = actions(screen, view, false);
            return (kit::text(screen, "title").into(), kit::detail(kit::text(screen, "found"), vec![], actions));
        }
        let (shown, more) = kit::visible(screen, kit::array(&screen["found"]).iter(), |row| format!("{} {}", kit::text(row, "title"), kit::text(row, "desc")));
        let mut rows = vec![];
        for row in shown {
            let actions = actions(row, view, true);
            let icon = kit::picture_or(kit::text(row, "icon"), kit::icon("document", "blue"));
            rows.push(Row { id: &row["place"].to_string(), title: kit::text(row, "title"), subtitle: kit::text(row, "desc"), icon, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let again = kit::refresh(view);
            let message = if kit::text(screen, "query").is_empty() { "SimpRead has not saved any articles yet." } else { "No title or description has these words." };
            rows.push(kit::nothing("No Articles", message, &[again]));
        }
        ("SimpRead".into(), kit::list(rows, kit::props(screen, "Search saved articles", more)))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

fn actions(row: &Value, view: &mut View, details: bool) -> Vec<String> {
    let mut ids = vec![kit::open(view, "Open Origin URL", kit::text(row, "url"))];
    if details {
        let target = json!({"kind": "article", "place": row["place"], "url": row["url"], "title": row["title"], "idx": row["idx"]});
        ids.push(view.action("Show Details", "push", target));
    }
    ids.extend(local_page(kit::text(row, "idx")).map(|url| kit::open(view, "Open Local File", &url)));
    ids.push(kit::refresh(view));
    ids
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&SimpRead, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_shows_everything_that_was_noted() {
        let article = json!({
            "title": "Про *Rust* 🦀", "url": "https://e.org/a", "create": "2026-01-02", "desc": "One", "note": "Two\nthree", "tags": ["a", "б"],
            "annotations": [
                {"id": 1000, "type": "paragraph", "html": "<p>Hello <b>you</b></p>", "note": "n", "tags": ["t"]},
                {"id": i64::MAX, "type": "img", "text": "https://e.org/p.png"},
                {"type": "code", "text": "a ```b``` c"},
                {"type": "img", "text": "file:///etc/passwd"}, 5,
            ],
        });
        let page = page(&article);
        for part in ["# Про \\*Rust\\* 🦀", "[e\\.org](https://e.org/a)", "> One", "> Two\n> three", "\\#a \\#б", "Hello **you**", "> n", "![](https://e.org/p.png)", "````\na ```b``` c\n````"] {
            assert!(page.contains(part), "{part} in {page}");
        }
        assert!(!page.contains("passwd"));
        assert!(page.matches("***").count() == 2, "{page}");
    }

    #[test]
    fn only_a_list_of_articles_is_accepted() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("simpread_config.json");
        let title = |path: &Path| read(path).unwrap_err().title;
        assert_eq!((title(&path), title(folder.path()).is_empty(), title(Path::new("a.json"))), ("File Not Found".into(), false, "Choose the SimpRead File".into()));
        for bad in ["", "[]", "{\"unrdist\": 5}", "{"] {
            std::fs::write(&path, bad).unwrap();
            assert_eq!(title(&path), "Not a SimpRead File", "{bad}");
        }
        std::fs::write(&path, "\u{feff}{\"unrdist\": [{\"title\": \"я\"}]}").unwrap();
        assert_eq!(read(&path).unwrap().len(), 1);
    }

    #[test]
    fn rows_are_short_and_addresses_checked() {
        let row = summary((3, &json!({"idx": 7, "title": "a", "favicon": "//res.wx.qq.com/x.ico"})));
        assert_eq!((kit::text(&row, "icon"), kit::text(&row, "idx")), ("https://res.wx.qq.com/x.ico", "7"));
        assert_eq!(local_page("7").as_deref(), Some("http://localhost:7026/reading/7"));
        assert_eq!((local_page("7/../x"), local_page("")), (None, None));
    }
}
