//! WebKit Developer Documentation: the search index of docs.webkit.org, read beside the list.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use crate::{html, net::Service};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SITE: &str = "https://docs.webkit.org/";

struct Docs;

/// A title with the few signs that the index writes as HTML.
fn title(raw: &str) -> String {
    kit::line(&raw.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"))
}

/// What a person sees of a text, for the search.
fn words(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut inside = false;
    for c in raw.chars() {
        match c {
            '<' => inside = true,
            '>' if inside => {
                inside = false;
                out.push(' ');
            }
            c if !inside => out.push(c),
            _ => {}
        }
    }
    let out = out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// The page of a document. The index can only name places on its own site.
fn address(location: &str) -> Option<String> {
    let url = Url::parse(SITE).ok()?.join(location).ok()?;
    (url.as_str().starts_with(SITE)).then(|| url.into())
}

/// The documents with a text. The headings without one lead nowhere.
fn documents(answer: &Value) -> Vec<Value> {
    let all = kit::array(&answer["docs"]).iter().filter(|doc| !text(doc, "text").trim().is_empty());
    all.filter_map(|doc| {
        let (name, body) = (title(text(doc, "title")), text(doc, "text"));
        Some(json!({"title": name, "url": address(text(doc, "location"))?, "text": body, "words": words(body)}))
    })
    .take(5000)
    .collect()
}

/// The documents that contain the search as it is typed, first those with it in the title.
fn found<'a>(rows: &'a [Value], query: &str) -> Vec<&'a Value> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return rows.iter().collect();
    }
    let named = |row: &&Value| text(row, "title").to_lowercase().contains(&query);
    let (mut first, others): (Vec<&Value>, Vec<&Value>) = rows.iter().partition(named);
    first.extend(others.into_iter().filter(|row| text(row, "words").contains(&query)));
    first
}

impl App for Docs {
    fn home(&self, _payload: &Value) -> Value {
        json!({"local": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let service = Service { name: "docs.webkit.org", reason: |_| None, secret: String::new() };
        let answer = service.read(|| web::Request::get(format!("{SITE}search/search_index.json")).limit(12_000_000).timeout(25)).await?;
        let rows = kit::aside_work(move || documents(&answer)).await?;
        if rows.is_empty() {
            return Err(service.strange());
        }
        screen["rows"] = Value::Array(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let mut rows = found(kit::array(&screen["rows"]), text(screen, "query"));
        let more = rows.len() > kit::shown(screen);
        rows.truncate(kit::shown(screen));
        let (room, again) = (kit::room(rows.len()), kit::refresh(view));
        let mut items = vec![];
        for (number, row) in rows.into_iter().enumerate() {
            let (name, url) = (text(row, "title"), text(row, "url"));
            let open = view.action("Open in Browser", "open", url);
            let mut item = Row { id: &format!("{number}:{url}"), title: name, icon: kit::glyph("¶"), actions: vec![open, again.clone()], ..Row::default() }.build();
            let body = Url::parse(url).map(|base| html::Converter { base: &base }.page(html::page(text(row, "text")).tree.root())).unwrap_or_default();
            kit::aside(&mut item, &ui::bounded(&format!("## {}\n\n{body}", ui::escape_markdown(name)), room), &[]);
            items.push(item);
        }
        let items = kit::rows_or(items, "No Documents Found", "Try fewer or other words.", &[again]);
        let mut root = kit::list(items, kit::searched("Search documents…", screen, more));
        root["props"]["isShowingDetail"] = json!(true);
        Page::new("WebKit Documentation", root)
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Docs, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_is_read_and_searched() {
        let answer = json!({"docs": [
            {"location": "a.html#one", "title": "Q&amp;A &lt;div&gt;", "text": "<p>Layout of <code>LayoutUnit</code> &amp; more</p>"},
            {"location": "a.html#two", "title": "Empty", "text": ""},
            {"location": "Other/b%20c.html", "title": "LayoutUnit", "text": "<p>Other words</p>"},
            {"location": "https://evil.example/", "title": "Elsewhere", "text": "x"},
            {"location": 5, "title": null, "text": ["x"]}, null, 7,
        ]});
        let rows = documents(&answer);
        assert_eq!(rows.iter().map(|row| text(row, "title")).collect::<Vec<_>>(), ["Q&A <div>", "LayoutUnit"]);
        assert_eq!(text(&rows[1], "url"), "https://docs.webkit.org/Other/b%20c.html");
        let names = |query: &str| found(&rows, query).into_iter().map(|row| text(row, "title").to_owned()).collect::<Vec<_>>();
        assert_eq!(names(" layoutunit "), ["LayoutUnit", "Q&A <div>"], "titles come first");
        assert_eq!(names("layoutunit & more"), ["Q&A <div>"], "a phrase across elements");
        assert_eq!(names("code"), Vec::<String>::new(), "tags are not text");
        assert_eq!(names("").len(), 2);
        assert!(documents(&json!([1])).is_empty() && documents(&json!({"docs": "x"})).is_empty());
    }
}
