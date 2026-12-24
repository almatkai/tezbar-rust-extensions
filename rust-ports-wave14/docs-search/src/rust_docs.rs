//! Rust docs: the item lists of the standard library, and the introduction of each item's page.
use crate::{
    docs::{self, Listing, Step},
    html::{self, Token},
};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

const SITE: &str = "https://doc.rust-lang.org/";
const LIMIT: usize = 16 * 1024 * 1024;
const RECENT: usize = 10;
const MODULES: &str = "Standard Library Modules";

fn item(title: &str, path: &str, kind: &str, page: &str) -> Value {
    json!({"title": title, "subtitle": path, "kind": kind, "page": page})
}

fn url_of(item: &Value) -> String {
    format!("{SITE}{}", ui::text(item, "page"))
}

fn kind(name: &str) -> &str {
    match name {
        "constant" => "const",
        "mod" => "module",
        "attribute" => "attr",
        "traitalias" => "trait alias",
        other => other,
    }
}

/// Links of a page as (class, target, text).
fn links(page: &str) -> Vec<(String, String, String)> {
    let mut found = vec![];
    let mut link: Option<(String, String, String)> = None;
    for token in html::tokens(page) {
        match token {
            Token::Open(tag) if tag.name == "a" => {
                link = tag.attr("href").map(|href| (tag.attr("class").unwrap_or_default(), href, String::new()));
            }
            Token::Text(raw) => {
                if let Some((.., text)) = &mut link {
                    text.push_str(&html::decode(raw));
                }
            }
            Token::Close(name) if name == "a" => found.extend(link.take()),
            _ => {}
        }
    }
    found
}

/// Modules, primitive types, macros and keywords, which only the front page of `std` lists.
fn front_page(page: &str) -> Vec<Value> {
    links(page)
        .into_iter()
        .filter(|(class, href, text)| {
            matches!(class.as_str(), "mod" | "primitive" | "macro" | "keyword" | "attr" | "attribute")
                && !text.trim().is_empty()
                && !href.starts_with("..")
                && !href.contains("://")
        })
        .map(|(class, href, text)| item(text.trim(), text.trim(), kind(&class), &format!("std/{href}")))
        .collect()
}

/// Every row of an `all.html` page; the file name tells the kind, as in `vec/struct.Vec.html`.
fn all_items(page: &str, library: &str) -> Vec<Value> {
    links(page)
        .into_iter()
        .filter(|(_, href, text)| !href.starts_with(['#', '.']) && !href.contains("://") && href.ends_with(".html") && !text.is_empty())
        .filter_map(|(_, href, path)| {
            let file = href.rsplit('/').next()?;
            let (prefix, rest) = file.split_once('.')?;
            // "index.html" is the way back to the front page.
            rest.contains('.').then_some(())?;
            let title = path.rsplit("::").next().unwrap_or(&path);
            Some(item(title, &path, kind(prefix), &format!("{library}/{href}")))
        })
        .collect()
}

async fn index() -> Result<Vec<Value>, String> {
    let page = |path: &str| {
        let url = format!("{SITE}{path}");
        async move { docs::get(&url, LIMIT).await }
    };
    let (front, std, core, alloc) = tokio::try_join!(page("std/index.html"), page("std/all.html"), page("core/all.html"), page("alloc/all.html"))?;
    tokio::task::spawn_blocking(move || merge(&front, &std, &core, &alloc))
        .await
        .map_err(|_| "The Rust documentation could not be read")?
}

/// `std` comes first, so its page is used for the many items it shares with `core` and `alloc`.
fn merge(front: &str, std: &str, core: &str, alloc: &str) -> Result<Vec<Value>, String> {
    let mut seen = HashSet::new();
    let items: Vec<Value> = [front_page(front), all_items(std, "std"), all_items(core, "core"), all_items(alloc, "alloc")]
        .into_iter()
        .flatten()
        .filter(|item| seen.insert(format!("{}:{}", ui::text(item, "kind"), ui::text(item, "subtitle"))))
        .collect();
    if items.is_empty() {
        return Err("The lists of doc.rust-lang.org have changed, so no items were found".into());
    }
    Ok(items)
}

// --- Favourites and recent items --------------------------------------------------------------

/// Changes the stored list called `name`.
async fn keep(ctx: &ExtensionContext, name: &'static str, item: &Value, toggle: bool) -> Result<bool, String> {
    let entry = item.clone();
    let store = sdk::update_store(ctx, "saved", move |store| {
        let mut list = docs::list(&store[name]).to_vec();
        let before = list.len();
        list.retain(|known| known["page"] != entry["page"]);
        if !toggle || list.len() == before {
            list.insert(0, entry);
        }
        if !toggle {
            list.truncate(RECENT);
        }
        store[name] = list.into();
        Ok(())
    })
    .await
    .map_err(|_| "The list could not be saved")?;
    Ok(docs::list(&store[name]).iter().any(|known| known["page"] == item["page"]))
}

fn sanitized(item: &Value) -> Value {
    self::item(ui::text(item, "title"), ui::text(item, "subtitle"), ui::text(item, "kind"), ui::text(item, "page"))
}

fn home(saved: &Value, items: &[Value]) -> Vec<Value> {
    let in_section = |section: &str, item: &Value| {
        let mut item = sanitized(item);
        item["section"] = section.into();
        item
    };
    let mut rows: Vec<Value> = docs::list(&saved["favorites"]).iter().map(|i| in_section("Favorites", i)).collect();
    rows.extend(docs::list(&saved["recent"]).iter().map(|i| in_section("Recent", i)));
    rows.extend(items.iter().filter(|i| i["kind"] == "module").map(|i| in_section(MODULES, i)));
    rows
}

/// Paths are listed without the library name, so "std::vec" has to find "vec".
fn wanted(query: &str) -> String {
    let query = query.trim();
    let bare = ["std::", "core::", "alloc::"].iter().find_map(|prefix| query.strip_prefix(prefix));
    bare.filter(|rest| !rest.is_empty()).unwrap_or(query).trim_end_matches(['!', ':']).to_owned()
}

// --- Screens ---------------------------------------------------------------------------------

fn colour(kind: &str) -> &'static str {
    match kind {
        "struct" | "type" => "blue",
        "enum" | "union" => "orange",
        "fn" => "green",
        "trait" | "trait alias" | "macro" | "derive" => "purple",
        "primitive" | "keyword" => "red",
        "module" => "yellow",
        _ => "gray",
    }
}

async fn show_list(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    let view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let mut listing = Listing {
        title: "Rust Standard Library",
        placeholder: "Search the standard library",
        nothing: "No items",
        query: Some(wanted(&query)),
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, "items", force, index()).await {
        Ok(loaded) => loaded,
        Err(reason) => return docs::show_failure(view, state, listing, &reason, "https://doc.rust-lang.org/std/"),
    };
    listing.warning = loaded.warning;
    // A damaged list of favourites must not keep the search from working.
    let saved = sdk::read_store(ctx, "saved").await.unwrap_or_default();
    let favourites: HashSet<&str> = docs::list(&saved["favorites"]).iter().map(|i| ui::text(i, "page")).collect();
    let home = if query.is_empty() { home(&saved, docs::list(&loaded.data)) } else { vec![] };
    let rows = if query.is_empty() { &home } else { docs::list(&loaded.data) };
    docs::show_list(view, state, listing, rows, |view, row| {
        let (path, kind, url) = (ui::text(row, "subtitle"), ui::text(row, "kind"), url_of(row));
        let is_favourite = favourites.contains(ui::text(row, "page"));
        let item = sanitized(row);
        let star = if is_favourite { "Remove from Favorites" } else { "Add to Favorites" };
        let actions = vec![
            view.action("Show Details", "details", item.clone()),
            view.action("Open in Browser", "visit", item.clone()),
            view.action(star, "favorite", item),
            view.action("Copy Path", "copy", path),
            view.action("Copy URL", "copy", url.as_str()),
        ];
        let id = format!("{}{url}", ui::text(row, "section"));
        let title = ui::text(row, "title");
        let mut node = ui::list_item(&id, title, if path == title { "" } else { path }, None, actions);
        node["props"]["accessories"] = json!([{"tag": {"value": kind, "color": colour(kind)}}]);
        if is_favourite {
            node["props"]["accessories"] = json!([{"text": "Favorite"}, {"tag": {"value": kind, "color": colour(kind)}}]);
        }
        node
    })
}

/// The first description on a page, or a note when the item has none.
fn introduction(page: &str, url: &str) -> String {
    let text = html::inner(page, |tag| tag.has_class("docblock")).map(|block| html::markdown(block, url, "rust"));
    text.filter(|t| !t.is_empty()).unwrap_or_else(|| "This item has no description.".into())
}

async fn show_details(state: &mut Value, force: bool) -> Value {
    let item = state["screen"]["item"].clone();
    let (title, path, url) = (ui::text(&item, "title"), ui::text(&item, "subtitle"), url_of(&item));
    let mut view = ui::View::default();
    let page = docs::page(&url, LIMIT, force).await;
    let mut actions = view.link_actions("Open in Browser", "Copy URL", &url);
    actions.push(view.action("Copy Path", "copy", path));
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let markdown = match page {
        Ok(page) => {
            actions.push(refresh);
            format!("# {}\n\n{}", ui::escape_markdown(title), introduction(&page, &url))
        }
        Err(reason) => {
            actions.insert(0, refresh);
            docs::failure_text("Could not load this page", &reason)
        }
    };
    let mut facts = vec![docs::fact("Type", ui::text(&item, "kind")), docs::fact("Path", path)];
    facts.extend(docs::fact_link("Read Online", "doc.rust-lang.org", &url));
    docs::show_page(view, state, path, &markdown, actions, facts)
}

/// An item from the session state, which has to stay on the documentation site.
fn checked(item: &Value) -> Result<Value, String> {
    let is_ours = Url::parse(&url_of(item)).is_ok_and(|url| url.host_str() == Some("doc.rust-lang.org"));
    is_ours.then(|| sanitized(item)).ok_or_else(|| "That item is not part of the Rust documentation".into())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut notice = None;
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, data) => {
            let item = checked(&data)?;
            match verb.as_str() {
                "details" => {
                    // The page matters more than the history, so a full disk does not stop it.
                    let _ = keep(ctx, "recent", &item, false).await;
                    docs::push(state, json!({"page": true, "item": item}));
                }
                "visit" => {
                    ui::open_url(ctx, &url_of(&item)).await?;
                    let _ = keep(ctx, "recent", &item, false).await;
                }
                "favorite" => {
                    let added = keep(ctx, "favorites", &item, true).await?;
                    notice = Some(if added { "Added to favorites" } else { "Removed from favorites" });
                }
                _ => return Ok(sdk::unchanged()),
            }
            false
        }
    };
    if state["screen"].is_object() {
        return Ok(show_details(state, force).await);
    }
    let mut reply = show_list(ctx, state, force).await;
    if let Some(text) = notice {
        reply["effects"] = json!([{"kind": "toast", "style": "success", "title": text, "message": ""}]);
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn short(items: &[Value]) -> Vec<String> {
        items.iter().map(|i| ["title", "subtitle", "kind", "page"].map(|k| ui::text(i, k)).join(" ")).collect()
    }

    #[test]
    fn lists_are_merged_and_std_wins() {
        let front = "<a class=\"mod\" href=\"vec/index.html\">vec</a><a class=\"macro\" href=\"macro.assert_eq.html\">assert_<wbr>eq</a>\
            <a class=\"mod\" href=\"../x/index.html\">x</a><a class=\"anchor\" href=\"#m\">m</a>";
        let std = "<a href=\"#\">All</a><a href=\"../std/index.html\">std</a><li><a href=\"vec/struct.Vec.html\">vec::Vec</a></li>\
            <a href=\"macro.assert_eq.html\">assert_eq</a><a href=\"index.html\">Crate</a>";
        let core = "<a href=\"vec/struct.Vec.html\">vec::Vec</a><a href=\"u8/constant.MAX.html\">u8::MAX</a>";
        let items = merge(front, std, core, "").unwrap();
        assert_eq!(
            short(&items),
            [
                "vec vec module std/vec/index.html",
                "assert_eq assert_eq macro std/macro.assert_eq.html",
                "Vec vec::Vec struct std/vec/struct.Vec.html",
                "MAX u8::MAX const core/u8/constant.MAX.html",
            ]
        );
        assert!(merge("", "<p>", "", "").is_err());
    }

    #[test]
    fn library_names_are_optional_in_a_search() {
        assert_eq!(wanted(" std::vec::Vec "), "vec::Vec");
        assert_eq!(wanted("println!"), "println");
        assert_eq!(wanted("std::"), "std");
        assert_eq!(wanted("\u{43f}\u{440}\u{1f642}"), "\u{43f}\u{440}\u{1f642}");
        let items = [item("Vec", "vec::Vec", "struct", "a"), item("VecDeque", "collections::VecDeque", "struct", "b"), item("Map", "x::Map", "struct", "c")];
        let found = |query: &str| docs::rank(&items, &wanted(query)).iter().map(|i| ui::text(i, "title").to_owned()).collect::<Vec<_>>();
        assert_eq!(found("vec"), ["Vec", "VecDeque"]);
        assert_eq!(found("std::vec::Vec"), ["Vec"]);
    }

    #[test]
    fn the_first_description_is_shown() {
        let page = "<nav>x</nav><div class=\"docblock\"><p>Grows.</p></div><div class=\"docblock\">Method</div>";
        assert_eq!(introduction(page, SITE), "Grows\\.");
        assert!(introduction("<p>x", SITE).contains("no description"));
        assert!(checked(&json!({"page": "std/vec/index.html"})).is_ok());
    }
}
