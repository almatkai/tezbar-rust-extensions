//! The Algolia search that several documentation websites use, with the public key of each site.
use crate::{docs, html};
use serde_json::{json, Value};
use tezbar_port_kit::{ui, web};

pub struct Site {
    pub app: &'static str,
    /// The search-only key that the website itself sends.
    pub key: &'static str,
    pub name: &'static str,
}

/// Sends one or more queries at once. Each needs an `indexName`; the results keep their order.
pub async fn search(site: &Site, mut queries: Vec<Value>) -> Result<Vec<Vec<Value>>, String> {
    for query in &mut queries {
        query["attributesToHighlight"] = json!([]);
        query["attributesToRetrieve"] = json!(["url", "hierarchy", "content", "productId"]);
    }
    let count = queries.len();
    let address = format!("https://{}-dsn.algolia.net/1/indexes/*/queries", site.app.to_lowercase());
    let reply = web::Request::post(address, json!({"requests": queries}))
        .header("X-Algolia-Application-Id", site.app)
        .header("X-Algolia-API-Key", site.key)
        .send()
        .await?;
    if matches!(reply.status, 401 | 403 | 404) {
        return Err(format!(
            "The search of {} refused the request (HTTP {}). It may have changed; the website still works.",
            site.name, reply.status
        ));
    }
    let found = reply.success()?.json()?;
    let hits: Option<Vec<Vec<Value>>> = docs::list(&found["results"]).iter().map(|r| r["hits"].as_array().cloned()).collect();
    hits.filter(|hits| hits.len() == count).ok_or_else(|| format!("The search of {} sent an unexpected answer", site.name))
}

/// The headings above a hit, from the most general to the most specific.
pub fn levels(hit: &Value) -> Vec<String> {
    let mut levels: Vec<String> =
        (0..=6).map(|n| clean(&hit["hierarchy"][format!("lvl{n}")])).filter(|level| !level.is_empty()).collect();
    levels.dedup();
    levels
}

pub fn clean(text: &Value) -> String {
    // Headings end with an invisible anchor mark on some sites.
    ui::clean_line(&html::decode(text.as_str().unwrap_or_default()).replace('\u{200b}', ""), 300)
}

/// The most specific heading is the title and the ones above it are the subtitle.
pub fn entry(hit: &Value) -> Option<Value> {
    let url = web::safe_link(ui::text(hit, "url"))?;
    let mut levels = levels(hit);
    let title = levels.pop()?;
    Some(json!({"title": title, "subtitle": levels.join(" \u{203a} "), "url": url}))
}

/// Keeps the first entry for each address. Some pages are indexed with and without ".html".
pub fn unique(entries: Vec<Value>) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    entries.into_iter().filter(|e| seen.insert(ui::text(e, "url").replace(".html", ""))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_deepest_heading_is_the_title() {
        let hit = json!({"url": "https://a.example/b#c", "hierarchy":
            {"lvl0": "Build", "lvl1": "Models &amp; more \u{200b}", "lvl2": "It&#x27;s set\u{200b}", "lvl3": null}});
        let found = entry(&hit).unwrap();
        assert_eq!((ui::text(&found, "title"), ui::text(&found, "subtitle")), ("It's set", "Build \u{203a} Models & more"));
        assert!(entry(&json!({"url": "https://a.example", "hierarchy": {}})).is_none());
        assert!(entry(&json!({"url": "javascript:x", "hierarchy": {"lvl0": "a"}})).is_none());
    }

    #[test]
    fn one_entry_for_each_page() {
        let rows = ["https://a.example/x.html#y", "https://a.example/x#y", "https://a.example/z"].map(|u| json!({"url": u}));
        assert_eq!(unique(rows.to_vec()).len(), 2);
    }
}