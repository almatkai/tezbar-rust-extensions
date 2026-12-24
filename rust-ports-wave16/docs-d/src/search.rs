//! Live search in the public Algolia index of a documentation website, next to its list of pages.
use crate::{
    docs::{self, Listing, Loaded},
    html,
};
use serde_json::{json, Value};
use std::{collections::HashSet, future::Future};
use tezbar_extension_sdk::CoreResult;
use tezbar_port_kit::{ui, web};
use url::Url;

/// The identifiers a documentation website gives to every visitor. They can only search.
pub struct Index {
    pub app: &'static str,
    pub key: &'static str,
    pub name: &'static str,
}

/// The records that match `query`, best first. `filter` is `facet:value` or empty.
pub async fn hits(index: &Index, query: &str, count: u64, filter: &str) -> Result<Vec<Value>, String> {
    let address = format!("https://{}-dsn.algolia.net/1/indexes/{}", index.app.to_lowercase(), index.name);
    let mut url = Url::parse(&address).map_err(|_| "Invalid address")?;
    url.query_pairs_mut().append_pair("query", query).append_pair("hitsPerPage", &count.to_string());
    if !filter.is_empty() {
        url.query_pairs_mut().append_pair("facetFilters", filter);
    }
    let reply = web::Request::get(url)
        .header("X-Algolia-Application-Id", index.app)
        .header("X-Algolia-API-Key", index.key)
        .limit(8 * 1024 * 1024)
        .send()
        .await?;
    if matches!(reply.status, 401 | 403) {
        return Err(format!("The search of this website refused the request (HTTP {}). Try again later.", reply.status));
    }
    let data = reply.success()?.json()?;
    match data["hits"].clone() {
        Value::Array(hits) => Ok(hits),
        _ => Err("The search answered with something unexpected".into()),
    }
}

/// The headings that lead to a record, from the page title down.
fn trail(hit: &Value) -> Vec<String> {
    (0..=6)
        .filter_map(|level| hit["hierarchy"][format!("lvl{level}")].as_str())
        .map(|name| ui::clean_line(html::decode(name).trim_start_matches(['#', ' ']), 300))
        .filter(|name| !name.is_empty())
        .collect()
}

/// Turns records into rows. `address` gives the page to open, or nothing to leave the record out.
pub fn rows(hits: &[Value], address: impl Fn(&str) -> Option<String>) -> Vec<Value> {
    let row = |hit: &Value| {
        let url = address(ui::text(hit, "url"))?;
        let mut trail = trail(hit);
        let title = trail.pop()?;
        let content = ui::clean_line(&html::text(ui::text(&hit["_highlightResult"]["content"], "value")), 400);
        let subtitle = if content.is_empty() { trail.join(" > ") } else { content };
        Some(json!({"title": title, "subtitle": subtitle, "url": url}))
    };
    let mut found = docs::unique(hits.iter().filter_map(row).collect());
    // A page and its first heading often look the same; the better match stays.
    let mut seen = HashSet::new();
    found.retain(|row| {
        let page = ui::text(row, "url").split('#').next().unwrap_or_default();
        seen.insert([ui::text(row, "title"), ui::text(row, "subtitle"), page].map(str::to_owned))
    });
    found
}

/// Shows the pages of a website, or what its search finds once something is typed.
pub async fn show(
    view: ui::View,
    state: &mut Value,
    mut listing: Listing<'_>,
    website: &str,
    pages: impl Future<Output = Result<Loaded, String>>,
    find: impl Future<Output = Result<Vec<Value>, String>>,
) -> CoreResult {
    if ui::text(state, "query").is_empty() {
        return Ok(match pages.await {
            Ok(loaded) => {
                listing.warning = loaded.warning;
                docs::show_list(view, state, listing, docs::list(&loaded.data), docs::link_row)
            }
            Err(reason) => docs::show_failure(view, state, listing, &reason, website),
        });
    }
    Ok(match find.await {
        Ok(found) => {
            listing.query = Some(String::new());
            docs::show_list(view, state, listing, &found, docs::link_row)
        }
        Err(reason) => {
            let reply = docs::show_failure(view, state, listing, &reason, website);
            // Other words are a new question, so typing on tries again.
            state["failed"] = "search".into();
            reply
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_become_rows() {
        let hits = [
            json!({"url": "https://a.example/p#x", "hierarchy": {"lvl0": "# Fields", "lvl1": "Text &amp; more", "lvl2": null}}),
            json!({"url": "https://a.example/p#x", "hierarchy": {"lvl0": "Same address"}}),
            json!({"url": "https://a.example/q", "hierarchy": {"lvl0": "Q"},
                "_highlightResult": {"content": {"value": "an <span class=\"h\">\u{44f}</span>\n word"}}}),
            json!({"url": "https://a.example/p#other", "hierarchy": {"lvl0": "Fields", "lvl1": "Text & more"}}),
            json!({"url": "https://a.example/none", "hierarchy": {}}),
            json!({"url": "https://a.example/gone", "hierarchy": {"lvl0": "Gone"}}),
            json!(7),
        ];
        let found = rows(&hits, |url| (!url.ends_with("gone")).then(|| url.to_owned()));
        assert_eq!(
            found,
            [
                json!({"title": "Text & more", "subtitle": "Fields", "url": "https://a.example/p#x"}),
                json!({"title": "Q", "subtitle": "an \u{44f} word", "url": "https://a.example/q"}),
            ]
        );
    }
}
