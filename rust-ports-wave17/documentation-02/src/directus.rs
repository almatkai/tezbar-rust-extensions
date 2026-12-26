//! The search of the Directus documentation.
use crate::kit::{self, text, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;

/// The documentation site asks this index with this public key, which can only search.
const SEARCH: &str = "https://T5BDNEU205-dsn.algolia.net/1/indexes/directus/query";
const APP: &str = "T5BDNEU205";
const PUBLIC_KEY: &str = "76eb519cf1a4492777a6991f75c5252b";

fn level(hit: &Value, depth: usize) -> String {
    kit::show(&hit["hierarchy"][format!("lvl{depth}")]).replace("&amp;", "&")
}

/// Hits below the title of a page. The others only name the page itself.
fn row(hit: &Value) -> Option<Value> {
    let parts: Vec<String> = (2..=6).map(|depth| level(hit, depth)).filter(|part| !part.is_empty()).collect();
    if level(hit, 2).is_empty() || text(hit, "url").is_empty() {
        return None;
    }
    Some(json!({"id": text(hit, "objectID"), "section": level(hit, 1), "title": parts.join(" "), "url": text(hit, "url")}))
}

struct Directus;

impl App for Directus {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "remote"})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let query = if text(screen, "query").is_empty() { "api" } else { text(screen, "query") };
        let question = json!({"query": query, "hitsPerPage": 15});
        // A search changes nothing, so it may be sent again.
        let ask = || Request::post(SEARCH, question.clone()).header("X-Algolia-Application-Id", APP).header("X-Algolia-API-Key", PUBLIC_KEY);
        let answer = kit::judge(&kit::read(ask).await?, "The documentation search")?;
        let hits = kit::rows(&answer["hits"], "The documentation search")?;
        screen["rows"] = hits.iter().filter_map(row).collect::<Vec<_>>().into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut rows = vec![];
        for (index, row) in kit::array(&screen["rows"]).iter().enumerate() {
            let url = text(row, "url");
            let actions = vec![kit::open(view, "Open in Browser", url), kit::copy(view, "Copy URL", url, "URL copied")];
            let line = Row { id: &format!("{index} {}", text(row, "id")), title: text(row, "title"), icon: kit::icon("document", "purple"), actions, ..Row::default() };
            rows.push((text(row, "section").to_owned(), line.build()));
        }
        let mut parts = kit::sections(rows);
        if parts.is_empty() {
            parts.push(kit::nothing("Whoops! We did not find any matches.", "", &[]));
        }
        ("Directus Documentation".into(), kit::list(parts, kit::props(screen, "Search Directus Documentation", false)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Directus, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_become_rows() {
        let hit = json!({"objectID": "1", "url": "https://e.org/#a", "hierarchy": {"lvl0": "X", "lvl1": "Поля &amp; Data", "lvl2": "A &amp; B", "lvl3": null, "lvl4": "C 👋"}});
        assert_eq!(row(&hit), Some(json!({"id": "1", "section": "Поля & Data", "title": "A & B C 👋", "url": "https://e.org/#a"})));
        for bad in [json!({"url": "https://e.org", "hierarchy": {"lvl1": "x", "lvl2": null}}), json!({"hierarchy": {"lvl2": "x"}}), json!(5), Value::Null] {
            assert_eq!(row(&bad), None, "{bad}");
        }
    }
}
