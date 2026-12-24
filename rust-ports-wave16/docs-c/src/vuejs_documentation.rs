//! Vue docs: the guide of Vue 3 or Vue 2, and the search of vuejs.org.
use crate::{
    algolia,
    docs::{self, Listing, Step},
    html, menu,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: algolia::Site =
    algolia::Site { app: "ML0LEBN7FQ", key: "f49cbd92a74532cc55cfbffa5e5a7d01", name: "vuejs.org" };
const VERSIONS: [(&str, &str); 2] = [("v3", "Vue 3"), ("v2", "Vue 2")];

fn website(version: &str) -> &'static str {
    if version == "v2" {
        "https://v2.vuejs.org/v2/guide/installation.html"
    } else {
        "https://vuejs.org/guide/introduction.html"
    }
}

/// The side menu of the guide.
fn chapters(page: &str, version: &str) -> Vec<Value> {
    let menu = html::inner(page, |tag| {
        if version == "v2" { tag.has_class("menu-root") } else { tag.attr("id").as_deref() == Some("VPSidebarNav") }
    });
    let heading = |tag: &html::Tag| matches!(tag.name.as_str(), "h2" | "h3");
    // A link to a part of a page only explains the switches above the menu.
    let page = |tag: &html::Tag| tag.attr("href").is_some_and(|href| !href.contains('#'));
    menu::links(menu.unwrap_or_default(), website(version), heading, page)
}

async fn guide(version: &str) -> Result<Vec<Value>, String> {
    let found = chapters(&docs::get(website(version), 4 * 1024 * 1024).await?, version);
    if found.is_empty() {
        return Err("The menu of the Vue guide has changed and could not be read. Searching still works.".into());
    }
    Ok(found)
}

fn entry(hit: &Value) -> Option<Value> {
    let mut entry = algolia::entry(hit)?;
    let mut levels = algolia::levels(hit);
    let section = if levels.len() > 1 { levels.remove(0) } else { String::new() };
    levels.pop();
    // The sentence that matched says more than the headings above it.
    let content = algolia::clean(&hit["content"]);
    entry["subtitle"] = if content.is_empty() { levels.join(" \u{203a} ") } else { content }.into();
    entry["section"] = section.into();
    Some(entry)
}

async fn search(query: &str, version: &str) -> Result<Vec<Value>, String> {
    let filter = format!("version:{version}");
    let ask = json!({"indexName": "vuejs", "query": query, "hitsPerPage": 50, "facetFilters": [filter]});
    let hits = algolia::search(&SITE, vec![ask]).await?;
    let mut found = algolia::unique(hits.iter().flatten().filter_map(entry).collect());
    docs::group(&mut found);
    Ok(found)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, _) if verb == "version" => {
            docs::choose(ctx, state, "version", payload).await?;
            false
        }
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    docs::pause(op).await;
    let version = if docs::choice(ctx, state, "version", "v3").await == "v2" { "v2" } else { "v3" };
    let query = ui::text(state, "query").to_owned();
    let mut warning = None;
    let found = if query.is_empty() {
        docs::cached(ctx, &format!("guide-{version}"), force, guide(version)).await.map(|loaded| {
            warning = loaded.warning;
            docs::list(&loaded.data).to_vec()
        })
    } else {
        search(&query, version).await
    };
    let mut view = ui::View::default();
    let listing = Listing {
        title: "Vue.js Documentation",
        placeholder: "Search the Vue documentation",
        nothing: "Nothing found",
        dropdown: Some(view.dropdown("Version", version, "version", VERSIONS.into_iter())),
        warning,
        ..Listing::default()
    };
    Ok(docs::show_hits(view, state, listing, found, website(version), |view, entry| docs::link_row(view, entry, None)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_guides_are_read() {
        let new = "<a href=/x>x</a><nav id=\"VPSidebarNav\"><a href=/guide/introduction#api>?</a><section><h2 class=t>Start<!----></h2>\
            <a class='link' href='/guide/introduction'><p>Introduction</p></a></section></nav>";
        let row = |section: &str, url: &str| json!({"title": "Introduction", "url": url, "section": section});
        assert_eq!(chapters(new, "v3"), [row("Start", "https://vuejs.org/guide/introduction")]);
        let old = "<ul class=\"menu-root\"><li><h3>Essentials</h3></li><li>\
            <a class='sidebar-link' href='/v2/guide/'>Introduction</a></li></ul><a href=/y>y</a>";
        assert_eq!(chapters(old, "v2"), [row("Essentials", "https://v2.vuejs.org/v2/guide/")]);
        assert!(chapters("<p>", "v3").is_empty());
    }

    #[test]
    fn results_show_the_sentence_that_matched() {
        let levels = json!({"lvl0": "API", "lvl1": "&lt;script&gt; \u{200b}", "lvl2": "Use"});
        let hit = |content: Value| json!({"url": "https://vuejs.org/a", "content": content, "hierarchy": levels});
        let row = entry(&hit(json!("Some &amp; text"))).unwrap();
        assert_eq!(["section", "title", "subtitle"].map(|key| ui::text(&row, key)), ["API", "Use", "Some & text"]);
        assert_eq!(entry(&hit(Value::Null)).unwrap()["subtitle"], "<script>");
        assert_eq!(entry(&json!({"url": "https://vuejs.org", "hierarchy": {"lvl0": "Only"}})).unwrap()["section"], "");
    }
}
