//! Inertia.js documentation, version 1.x: the pages on laravel.com and the search of the website.
use crate::{
    docs::{self, Listing, Loaded, Step},
    html::{self, Token},
    search::{self, Index},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const PAGE_LIMIT: usize = 8 * 1024 * 1024;
const START: &str = "https://laravel.com/inertia/docs/1.x/introduction";
const FOLDER: &str = "/inertia/docs/1.x/";
const INDEX: Index = Index { app: "BH4D9OD16A", key: "ea9f3351550104420cd3c7b4e2b9b7b1", name: "inertiajs" };

/// The side menu: headings with a list of pages below each one.
fn menu(page: &str) -> Vec<Value> {
    let mut pages = vec![];
    let (mut section, mut heading) = (String::new(), None::<String>);
    let mut link: Option<(String, String)> = None;
    for token in html::tokens(page) {
        match token {
            Token::Open(tag) if tag.name == "h2" => heading = Some(String::new()),
            Token::Close(name) if name == "h2" => section = ui::clean_line(&heading.take().unwrap_or_default(), 200),
            Token::Open(tag) if tag.name == "a" => {
                link = tag.attr("href").filter(|href| href.starts_with(FOLDER)).map(|href| (href, String::new()));
            }
            Token::Text(raw) => {
                if let Some(label) = link.as_mut().map(|(_, label)| label).or(heading.as_mut()) {
                    label.push_str(&html::decode(raw));
                }
            }
            Token::Close(name) if name == "a" => {
                let Some((href, label)) = link.take() else { continue };
                let path = href.split('#').next().unwrap_or(&href);
                pages.push(json!({
                    "title": ui::clean_line(&label, 200),
                    "section": section,
                    "keywords": path.trim_start_matches(FOLDER),
                    "url": format!("https://laravel.com{path}"),
                }));
            }
            _ => {}
        }
    }
    // Links inside the text come after the menu and repeat its pages.
    docs::unique(pages)
}

async fn pages() -> Result<Vec<Value>, String> {
    let pages = menu(&docs::get(START, PAGE_LIMIT).await?);
    if pages.is_empty() {
        return Err("The list of pages was not found on laravel.com. The website may have changed.".into());
    }
    Ok(pages)
}

/// The search still knows the pages by their old addresses. Pages that version 1.x does not have
/// any more, such as release notes, are left out.
fn address(pages: &[Value], url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://inertiajs.com/")?;
    let (path, anchor) = rest.split_once('#').unwrap_or((rest, ""));
    let page = pages.iter().find(|page| ui::text(page, "keywords") == path)?;
    let anchor = if matches!(anchor, "" | "top") { String::new() } else { format!("#{anchor}") };
    Some(format!("{}{anchor}", ui::text(page, "url")))
}

async fn load(ctx: &ExtensionContext, force: bool) -> Result<Loaded, String> {
    docs::cached(ctx, "pages", 1, force, pages()).await
}

async fn find(ctx: &ExtensionContext, query: &str, force: bool) -> Result<Vec<Value>, String> {
    let (list, hits) = tokio::join!(load(ctx, force), search::hits(&INDEX, query, 60, ""));
    let (list, hits) = (list?, hits?);
    Ok(search::rows(&hits, |url| address(docs::list(&list.data), url)))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    let listing = Listing {
        title: "Inertia.js Documentation",
        placeholder: "Search the docs of Inertia.js 1.x",
        nothing: "No pages",
        ..Listing::default()
    };
    let query = ui::text(state, "query").to_owned();
    search::show(ui::View::default(), state, listing, START, load(ctx, force), find(ctx, &query, force)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "<nav><h2><button>Getting Started<svg><path/></svg></button></h2>\
        <ul><li><a href=\"/inertia/docs/1.x/introduction\">Introduction</a></li></ul>\
        <h2>The Basics</h2><a href=\"/inertia/docs/1.x/title-and-meta\">Title &amp; Meta</a><a href=\"/other\">Other</a></nav>\
        <h2>Text</h2><a href=\"/inertia/docs/1.x/introduction#x\">see here</a>";

    #[test]
    fn the_menu_is_read_once() {
        let found = menu(PAGE);
        let short: Vec<_> =
            found.iter().map(|p| (ui::text(p, "section"), ui::text(p, "title"), ui::text(p, "keywords"))).collect();
        assert_eq!(
            short,
            [("Getting Started", "Introduction", "introduction"), ("The Basics", "Title & Meta", "title-and-meta")]
        );
        assert_eq!(found[1]["url"], "https://laravel.com/inertia/docs/1.x/title-and-meta");
        assert!(menu("").is_empty());
    }

    #[test]
    fn old_addresses_lead_to_the_new_pages() {
        let pages = menu(PAGE);
        let to = |url| address(&pages, url);
        assert_eq!(
            to("https://inertiajs.com/title-and-meta#multiple").unwrap(),
            "https://laravel.com/inertia/docs/1.x/title-and-meta#multiple"
        );
        assert_eq!(to("https://inertiajs.com/introduction#top").unwrap(), START);
        for gone in ["https://inertiajs.com/", "https://inertiajs.com/releases/a-1", "https://elsewhere.example/introduction"] {
            assert_eq!(to(gone), None, "{gone}");
        }
    }
}
