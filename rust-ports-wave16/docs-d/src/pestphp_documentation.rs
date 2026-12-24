//! Pest documentation: the page list of pestphp.com and the search of the website.
use crate::{
    docs::{self, Listing, Step},
    search::{self, Index},
};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: &str = "https://pestphp.com/";
const INDEX: Index = Index { app: "BH4D9OD16A", key: "d25b0b281fd72e7b8ce770857fff45bf", name: "pestphp" };

/// The list names a text version of each page; the page itself is one level up.
fn pages(text: &str) -> Vec<Value> {
    let mut pages = docs::link_lists(text, SITE);
    pages.retain_mut(|page| {
        let url = ui::text(page, "url").trim_end_matches("/llms.txt").to_owned();
        let is_page = url.starts_with("https://pestphp.com/docs/");
        page["url"] = url.into();
        is_page
    });
    docs::unique(pages)
}

async fn load() -> Result<Vec<Value>, String> {
    let pages = pages(&docs::get("https://pestphp.com/llms.txt", 2 * 1024 * 1024).await?);
    if pages.is_empty() {
        return Err("The page list of pestphp.com is empty. The website may have changed.".into());
    }
    Ok(pages)
}

/// The search lists some pages twice, with and without a slash at the end. Its changelog is gone.
fn address(url: &str) -> Option<String> {
    let (page, anchor) = url.split_at(url.find('#').unwrap_or(url.len()));
    let page = page.trim_end_matches('/');
    (!page.ends_with("/docs/changelog")).then(|| format!("{page}{anchor}"))
}

async fn find(query: &str) -> Result<Vec<Value>, String> {
    Ok(search::rows(&search::hits(&INDEX, query, 40, "").await?, address))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    let listing = Listing {
        title: "Pest Documentation",
        placeholder: "Search the Pest docs",
        nothing: "No pages",
        ..Listing::default()
    };
    let query = ui::text(state, "query").to_owned();
    let list = docs::cached(ctx, "pages", 1, force, load());
    search::show(ui::View::default(), state, listing, "https://pestphp.com/docs/installation", list, find(&query)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_come_from_the_text_index() {
        let found = pages(
            "# Pest\n## Start\n- [Install](https://pestphp.com/docs/installation/llms.txt): How to\n- [Home](https://pestphp.com/)",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["url"], "https://pestphp.com/docs/installation");
        assert_eq!((ui::text(&found[0], "section"), ui::text(&found[0], "text")), ("Start", "How to"));
    }

    #[test]
    fn addresses_are_the_same_with_and_without_a_slash() {
        assert_eq!(address("https://pestphp.com/docs/expectations/#a").unwrap(), "https://pestphp.com/docs/expectations#a");
        assert_eq!(address("https://pestphp.com/docs/expectations").unwrap(), "https://pestphp.com/docs/expectations");
        assert_eq!(address("https://pestphp.com/docs/changelog#v1"), None);
    }
}
