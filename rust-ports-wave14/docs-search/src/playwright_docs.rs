//! Playwright docs: the pages come from the side menu of playwright.dev and open in the browser.
use crate::{
    docs::{self, Listing, Step},
    html::{self, Token},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: &str = "https://playwright.dev";
const START: &str = "/docs/intro";
const API: &str = "/docs/api/class-playwright";
const PAGE_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct Menu {
    pages: Vec<Value>,
    /// First pages of the groups that are folded, so that their other pages are missing here.
    folded: Vec<(String, String)>,
}

/// Reads the side menu. Its entries carry their depth and kind in class names.
fn menu(page: &str) -> Menu {
    let mut menu = Menu::default();
    let Some(nav) = html::inner(page, |tag| tag.has_class("theme-doc-sidebar-menu")) else { return menu };
    let (mut section, mut group) = (String::new(), String::new());
    let (mut level, mut is_group, mut folded) = (0, false, false);
    let mut link: Option<(String, String)> = None;
    for token in html::tokens(nav) {
        match token {
            Token::Open(tag) if tag.name == "li" => {
                level = if tag.has_class("theme-doc-sidebar-item-category-level-1") || tag.has_class("theme-doc-sidebar-item-link-level-1") { 1 } else { 2 };
                is_group = tag.has_class("theme-doc-sidebar-item-category");
                folded = tag.has_class("menu__list-item--collapsed");
            }
            Token::Open(tag) if tag.name == "a" => link = tag.attr("href").map(|href| (href, String::new())),
            Token::Text(raw) => {
                if let Some((_, label)) = &mut link {
                    label.push_str(&html::decode(raw));
                }
            }
            Token::Close(name) if name == "a" => {
                let Some((href, label)) = link.take() else { continue };
                let title = ui::clean_line(&label, 200);
                if title.is_empty() || !href.starts_with('/') {
                    continue;
                }
                if is_group && level == 1 {
                    (section, group) = (title, String::new());
                    if folded {
                        menu.folded.push((section.clone(), href));
                    }
                } else if is_group {
                    group = title;
                } else {
                    let section = match (level, group.as_str()) {
                        (1, _) => "More".to_owned(),
                        (_, "") => section.clone(),
                        (_, group) => format!("{section}: {group}"),
                    };
                    menu.pages.push(json!({"title": title, "section": section, "keywords": href, "url": format!("{SITE}{href}")}));
                }
            }
            _ => {}
        }
    }
    menu
}

async fn load(path: &str) -> Result<Menu, String> {
    Ok(menu(&docs::get(&format!("{SITE}{path}"), PAGE_LIMIT).await?))
}

async fn index() -> Result<Vec<Value>, String> {
    let (main, api) = tokio::join!(load(START), load(API));
    let (mut main, api) = (main?, api?);
    // A folded group is only complete on one of its own pages.
    for (section, first) in std::mem::take(&mut main.folded).into_iter().take(8) {
        let more = load(&first).await?;
        main.pages.extend(more.pages.into_iter().filter(|page| page["section"] == section.as_str()));
    }
    main.pages.extend(api.pages);
    if main.pages.is_empty() {
        return Err("The side menu of playwright.dev was not found. The site may have changed.".into());
    }
    let (menu, more): (Vec<Value>, Vec<Value>) = main.pages.into_iter().partition(|page| page["section"] != "More");
    let mut pages: Vec<Value> = menu.into_iter().chain(more).collect();
    docs::group(&mut pages);
    Ok(pages)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    let view = ui::View::default();
    let mut listing = Listing {
        title: "Playwright Documentation",
        placeholder: "Search documentation",
        nothing: "No pages",
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, "pages", force, index()).await {
        Ok(loaded) => loaded,
        Err(reason) => return Ok(docs::show_failure(view, state, listing, &reason, "https://playwright.dev/docs/intro")),
    };
    listing.warning = loaded.warning;
    Ok(docs::show_list(view, state, listing, docs::list(&loaded.data), |view, page| {
        let url = ui::text(page, "url");
        let actions = view.link_actions("Open in Browser", "Copy URL", url);
        let id = format!("{} {url}", ui::text(page, "section"));
        ui::list_item(&id, ui::text(page, "title"), "", Some(ui::text(page, "section")), actions)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_side_menu_is_read_with_its_groups() {
        let item = "theme-doc-sidebar-item";
        let html = format!(
            "<a href=/x>Top</a><ul class=\"theme-doc-sidebar-menu menu__list\">\
             <li class=\"{item}-category {item}-category-level-1\"><a href=/docs/intro><span>Getting &amp; Started</span></a>\
             <ul><li class=\"{item}-link {item}-link-level-2\"><a href=/docs/intro>Installation</a>\
             <li class=\"{item}-category {item}-category-level-2\"><a href=/docs/g>Classes</a>\
             <ul><li class=\"{item}-link {item}-link-level-3\"><a href=/docs/api/page>Page</a></ul></ul>\
             <li class=\"{item}-category {item}-category-level-1 menu__list-item--collapsed\"><a href=/docs/docker>Integrations</a>\
             <li class=\"{item}-link {item}-link-level-1\"><a href=/docs/release-notes>Release notes</a>\
             <li class=\"{item}-link {item}-link-level-1\"><a href=https://other.example>Away</a></ul>"
        );
        let menu = menu(&html);
        let found: Vec<_> = menu.pages.iter().map(|p| (ui::text(p, "section"), ui::text(p, "title"))).collect();
        assert_eq!(
            found,
            [("Getting & Started", "Installation"), ("Getting & Started: Classes", "Page"), ("More", "Release notes")]
        );
        assert_eq!(menu.pages[0]["url"], "https://playwright.dev/docs/intro");
        assert_eq!(menu.folded, [("Integrations".to_owned(), "/docs/docker".to_owned())]);
    }
}
