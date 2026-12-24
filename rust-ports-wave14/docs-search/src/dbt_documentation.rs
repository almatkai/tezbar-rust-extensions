//! dbt docs: the search of docs.getdbt.com, with the code samples of each page.
use crate::{
    docs::{self, Listing, Step},
    html,
};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

// The public search-only key that the website itself sends.
const APP: &str = "57ZWAOQC7F";
const KEY: &str = "04a5092253f5120fdff2c77b3847d0e1";
const SEARCH: &str = "https://57zwaoqc7f-dsn.algolia.net/1/indexes/dbt/query";
const SITE: &str = "https://docs.getdbt.com";
const PAGE_LIMIT: usize = 8 * 1024 * 1024;

/// The most specific heading is the title and the ones above it are the subtitle.
fn entry(hit: &Value) -> Option<Value> {
    let url = web::safe_link(ui::text(hit, "url"))?;
    let mut levels: Vec<String> = (0..=6)
        .filter_map(|n| hit["hierarchy"][format!("lvl{n}")].as_str())
        .map(|level| ui::clean_line(&html::decode(level).replace('\u{200b}', ""), 300))
        .filter(|level| !level.is_empty())
        .collect();
    let title = levels.pop()?;
    levels.dedup();
    Some(json!({"id": ui::text(hit, "objectID"), "title": title, "path": levels.join(" \u{203a} "), "url": url}))
}

async fn search(query: &str) -> Result<Vec<Value>, String> {
    let reply = web::Request::post(SEARCH, json!({"query": query, "hitsPerPage": docs::PAGE}))
        .header("X-Algolia-Application-Id", APP)
        .header("X-Algolia-API-Key", KEY)
        .send()
        .await?;
    if matches!(reply.status, 401 | 403) {
        return Err(format!("The search of docs.getdbt.com refused the request (HTTP {}). It may have changed; the website still works.", reply.status));
    }
    let found = reply.success()?.json()?;
    let hits = found["hits"].as_array().ok_or("The search of docs.getdbt.com sent an unexpected answer")?;
    let mut seen = std::collections::HashSet::new();
    Ok(hits.iter().filter_map(entry).filter(|e| seen.insert(ui::text(e, "id").to_owned())).collect())
}

/// Code blocks of a page, without the short code words inside sentences.
fn snippets(page: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for block in html::all_inner(page, |tag| tag.name == "pre", 200) {
        let code = ui::bounded(&html::code(block), 20_000);
        if !code.trim().is_empty() && !found.contains(&code) {
            found.push(code);
        }
    }
    let mut room = 400_000usize;
    found.retain(|code| {
        room = room.saturating_sub(code.len());
        room > 0
    });
    found
}

async fn show_search(state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let result = search(&query).await;
    let view = ui::View::default();
    let listing = Listing {
        title: "dbt Documentation",
        placeholder: "Search dbt documentation",
        nothing: "Nothing found",
        // The service has already ranked the results.
        query: Some(String::new()),
        ..Listing::default()
    };
    match result {
        Ok(found) => docs::show_list(view, state, listing, &found, |view, hit| {
            let url = ui::text(hit, "url");
            let mut actions = view.link_actions("Open in Browser", "Copy URL", url);
            actions.push(view.action("Show Code Snippets", "snippets", json!({"url": url, "title": hit["title"]})));
            ui::list_item(ui::text(hit, "id"), ui::text(hit, "title"), ui::text(hit, "path"), None, actions)
        }),
        Err(reason) => {
            let reply = docs::show_failure(view, state, listing, &reason, SITE);
            // Each search is a new request, so typing may try again.
            state["failed"] = false.into();
            reply
        }
    }
}

async fn show_snippets(state: &mut Value, force: bool) -> Value {
    let (url, title) = (ui::text(&state["screen"], "url").to_owned(), ui::text(&state["screen"], "title").to_owned());
    let view = ui::View::default();
    let listing = Listing {
        title: "Code Snippets",
        placeholder: "Search code",
        nothing: "This page has no code snippets",
        detail: true,
        back: true,
        ..Listing::default()
    };
    let found = match docs::page(&url, PAGE_LIMIT, force).await {
        Ok(page) => snippets(&page),
        Err(reason) => return docs::show_failure(view, state, listing, &reason, &url),
    };
    let rows: Vec<Value> = found
        .iter()
        .enumerate()
        .map(|(n, code)| json!({"id": n.to_string(), "title": ui::clean_line(code, 200), "code": code, "text": code}))
        .collect();
    let listing = Listing { detail: !rows.is_empty(), ..listing };
    docs::show_list(view, state, listing, &rows, |view, row| {
        let code = ui::text(row, "code");
        let mut actions = vec![
            view.action("Copy Code", "copy", code),
            view.action("Show Full Size", "code", json!({"code": code, "url": url, "title": title})),
        ];
        actions.extend(view.link_actions("Open Page in Browser", "Copy Page URL", &url));
        let mut item = ui::list_item(ui::text(row, "id"), ui::text(row, "title"), "", None, actions);
        item["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": html::fenced("", code)}), vec![])]);
        item
    })
}

fn show_code(state: &mut Value) -> Value {
    let screen = state["screen"].clone();
    let (code, url) = (ui::text(&screen, "code"), ui::text(&screen, "url"));
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Copy Code", "copy", code)];
    actions.extend(view.link_actions("Open Page in Browser", "Copy Page URL", url));
    docs::show_page(view, state, ui::text(&screen, "title"), &html::fenced("", code), actions, vec![])
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, data) => {
            let screen = match verb.as_str() {
                "snippets" => json!({"url": data["url"], "title": data["title"]}),
                "code" => json!({"page": true, "url": data["url"], "title": data["title"], "code": data["code"]}),
                _ => return Ok(sdk::unchanged()),
            };
            docs::push(state, screen);
            false
        }
    };
    if state["screen"]["page"] == true {
        return Ok(show_code(state));
    }
    if state["screen"].is_object() {
        return Ok(show_snippets(state, force).await);
    }
    if op == "extension:search-text-changed" {
        // A newer key press cancels this call, so only the last one reaches the service.
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Ok(show_search(state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_deepest_heading_is_the_title() {
        let hit = json!({"objectID": "1", "url": "https://docs.getdbt.com/a#b", "hierarchy":
            {"lvl0": "Build", "lvl1": "Models &amp; more", "lvl2": "It&#x27;s set\u{200b}", "lvl3": null}});
        let entry = entry(&hit).unwrap();
        assert_eq!((ui::text(&entry, "title"), ui::text(&entry, "path")), ("It's set", "Build \u{203a} Models & more"));
        assert!(super::entry(&json!({"url": "https://docs.getdbt.com", "hierarchy": {}})).is_none());
        assert!(super::entry(&json!({"url": "javascript:x", "hierarchy": {"lvl0": "a"}})).is_none());
    }

    #[test]
    fn code_blocks_are_collected_once() {
        let page = "<p><code>dbt run</code></p><pre class=x><code><div class=token-line><span>select</span> 1<br/></div>\
            <div class=token-line>from a &lt; b<br/></div></code></pre><pre><code>select 1\nfrom a &lt; b</code></pre><pre></pre>";
        assert_eq!(snippets(page), ["select 1\nfrom a < b"]);
        assert!(snippets("<p>none").is_empty());
    }
}
