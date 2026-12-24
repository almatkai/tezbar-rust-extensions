//! Helm documentation: the side menu of the chosen version, and the search of the Helm website.
use crate::{
    docs::{self, Listing, Step},
    html::{self, Token},
    search::{self, Index},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

const PAGE_LIMIT: usize = 4 * 1024 * 1024;
const VERSION_3: &str = "https://helm.sh/docs/v3/";

struct Version {
    name: &'static str,
    start: &'static str,
    index: Index,
}

static VERSIONS: [Version; 3] = [
    Version {
        name: "v3.8.0",
        start: VERSION_3,
        index: Index { app: "BH4D9OD16A", key: "8bca76b0664b04581dc9f9854e844a90", name: "helm" },
    },
    Version {
        name: "v2.16.7",
        start: "https://v2.helm.sh/docs/",
        index: Index { app: "BH4D9OD16A", key: "e53da48b1097ca611dcbe7b0ac0611c9", name: "helm_v2" },
    },
    Version {
        name: "v2.14.0",
        start: "https://v2-14-0.helm.sh/docs/",
        index: Index { app: "BH4D9OD16A", key: "e53da48b1097ca611dcbe7b0ac0611c9", name: "helm_v2" },
    },
];

/// The default of the setting is "master", which is no version of its own: it means the newest.
fn version(name: &str) -> &'static Version {
    VERSIONS.iter().find(|version| version.name == name).unwrap_or(&VERSIONS[0])
}

fn page(section: &str, title: &str, base: &str, href: &str) -> Option<Value> {
    let url = Url::parse(base).ok()?.join(href).ok()?;
    Some(json!({"title": ui::clean_line(title, 200), "section": section, "keywords": url.path(), "url": url.as_str()}))
}

#[derive(Default)]
struct Menu {
    pages: Vec<Value>,
    /// Groups that are closed on this page: their name and first page.
    closed: Vec<(String, String)>,
}

/// The side menu of version 3. The depth and kind of a row are in its class names.
fn menu(html: &str) -> Menu {
    let mut menu = Menu::default();
    let Some(nav) = html::inner(html, |tag| tag.has_class("theme-doc-sidebar-menu")) else { return menu };
    let mut section = String::new();
    let (mut top, mut is_group, mut closed) = (true, false, false);
    let mut link: Option<(String, String)> = None;
    for token in html::tokens(nav) {
        match token {
            Token::Open(tag) if tag.name == "li" => {
                is_group = tag.has_class("theme-doc-sidebar-item-category");
                top = tag.has_class("theme-doc-sidebar-item-category-level-1")
                    || tag.has_class("theme-doc-sidebar-item-link-level-1");
                closed = tag.has_class("menu__list-item--collapsed");
            }
            Token::Open(tag) if tag.name == "a" => link = tag.attr("href").map(|href| (href, String::new())),
            Token::Text(raw) => {
                if let Some((_, label)) = &mut link {
                    label.push_str(&html::decode(raw));
                }
            }
            Token::Close(name) if name == "a" => {
                let Some((href, label)) = link.take() else { continue };
                if is_group && top {
                    section = ui::clean_line(&label, 200);
                    if closed {
                        menu.closed.push((section.clone(), href));
                    }
                } else if !is_group {
                    let section = if top { "More" } else { &section };
                    menu.pages.extend(page(section, &label, VERSION_3, &href));
                }
            }
            _ => {}
        }
    }
    menu
}

/// The side menu of version 2: groups with a link of their own, and the pages below them.
fn old_menu(html: &str, base: &str) -> Vec<Value> {
    let mut pages = vec![];
    let (mut section, mut depth) = (String::new(), 0);
    let mut link: Option<(String, String)> = None;
    for token in html::tokens(html) {
        match token {
            Token::Open(tag) if tag.name == "li" => {
                depth = match () {
                    _ if tag.has_class("toctree-l1") => 1,
                    _ if tag.has_class("toctree-l2") => 2,
                    _ => 0,
                };
            }
            Token::Open(tag) if tag.name == "a" && depth > 0 => {
                link = tag.attr("href").map(|href| (href, String::new()));
            }
            Token::Text(raw) => {
                if let Some((_, label)) = &mut link {
                    label.push_str(&html::decode(raw));
                }
            }
            Token::Close(name) if name == "a" => {
                let Some((href, label)) = link.take() else { continue };
                if depth == 1 {
                    section = ui::clean_line(&label, 200);
                } else {
                    pages.extend(page(&section, &label, base, &href));
                }
            }
            _ => {}
        }
    }
    pages
}

async fn pages(version: &Version) -> Result<Vec<Value>, String> {
    let start = docs::get(version.start, PAGE_LIMIT).await?;
    let pages = if version.start == VERSION_3 {
        let mut main = menu(&start);
        // A closed group lists its pages only on a page of its own.
        let closed: Vec<(String, String)> = std::mem::take(&mut main.closed)
            .into_iter()
            .take(20)
            .filter_map(|(section, href)| Some((section, Url::parse(VERSION_3).ok()?.join(&href).ok()?.into())))
            .collect();
        let urls = closed.iter().map(|(_, url)| url.clone()).collect();
        for (found, (section, _)) in docs::many(urls, PAGE_LIMIT).await.into_iter().zip(&closed) {
            main.pages.extend(menu(&found?).pages.into_iter().filter(|page| page["section"] == section.as_str()));
        }
        let (more, mut pages): (Vec<Value>, Vec<Value>) =
            main.pages.into_iter().partition(|page| page["section"] == "More");
        pages.extend(more);
        pages
    } else {
        old_menu(&start, version.start)
    };
    let pages = docs::unique(pages);
    if pages.is_empty() {
        return Err("The side menu of the Helm website was not found. The website may have changed.".into());
    }
    Ok(pages)
}

/// The search knows version 3 under the addresses that now belong to version 4.
fn address(version: &Version, url: &str) -> Option<String> {
    match url.strip_prefix("https://helm.sh/docs/") {
        Some(rest) if !rest.starts_with("v3/") && version.start == VERSION_3 => Some(format!("{VERSION_3}{rest}")),
        _ => Some(url.to_owned()),
    }
}

async fn find(version: &Version, query: &str) -> Result<Vec<Value>, String> {
    let hits = search::hits(&version.index, query, 40, "tags:docs").await?;
    Ok(search::rows(&hits, |url| address(version, url)))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    let version = version(ui::text(&payload["preferences"], "version"));
    let placeholder = format!("Search the docs of Helm {}", version.name);
    let listing = Listing { title: "Helm Documentation", placeholder: &placeholder, nothing: "No pages", ..Listing::default() };
    let query = ui::text(state, "query").to_owned();
    let store = format!("pages-{}", version.name.replace('.', "-"));
    let list = docs::cached(ctx, &store, 1, force, pages(version));
    search::show(ui::View::default(), state, listing, version.start, list, find(version, &query)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(pages: &[Value]) -> Vec<(&str, &str, &str)> {
        pages.iter().map(|p| (ui::text(p, "section"), ui::text(p, "title"), ui::text(p, "url"))).collect()
    }

    #[test]
    fn the_menu_of_version_3_is_read() {
        let item = "theme-doc-sidebar-item";
        let html = format!(
            "<ul class=\"theme-doc-sidebar-menu\"><li class=\"{item}-link {item}-link-level-1\"><a href=/docs/v3/>Docs Home</a>\
             <li class=\"{item}-category {item}-category-level-1\"><div><a href=/docs/v3/intro/><span>Intro &amp; more</span></a></div>\
             <ul><li class=\"{item}-link {item}-link-level-2\"><a href=/docs/v3/intro/install>Install</a></ul>\
             <li class=\"{item}-category {item}-category-level-1 menu__list-item--collapsed\"><a href=/docs/v3/topics/>Topics</a></ul>"
        );
        let menu = menu(&html);
        assert_eq!(
            seen(&menu.pages),
            [("More", "Docs Home", "https://helm.sh/docs/v3/"), ("Intro & more", "Install", "https://helm.sh/docs/v3/intro/install")]
        );
        assert_eq!(menu.closed, [("Topics".to_owned(), "/docs/v3/topics/".to_owned())]);
    }

    #[test]
    fn the_menu_of_version_2_is_read() {
        let html = "<li><a href=/blog>Blog</a></li><li class=\"nav toctree-l1\"><a href=/docs/using_helm/><span>Using Helm <span></a>\
            <ul><li class=toctree-l2><a href=../../docs/using_helm/#quickstart-guide>Quickstart</a></li></ul></li>";
        assert_eq!(
            seen(&old_menu(html, "https://v2.helm.sh/docs/")),
            [("Using Helm", "Quickstart", "https://v2.helm.sh/docs/using_helm/#quickstart-guide")]
        );
    }

    #[test]
    fn versions_and_addresses() {
        assert_eq!(version("master").name, "v3.8.0");
        assert_eq!(version("v2.14.0").start, "https://v2-14-0.helm.sh/docs/");
        let to = |n: usize, url: &str| address(&VERSIONS[n], url).unwrap();
        assert_eq!(to(0, "https://helm.sh/docs/topics/charts/#a"), "https://helm.sh/docs/v3/topics/charts/#a");
        assert_eq!(to(0, "https://helm.sh/docs/v3/x"), "https://helm.sh/docs/v3/x");
        assert_eq!(to(1, "https://v2.helm.sh/docs/x/"), "https://v2.helm.sh/docs/x/");
    }
}
