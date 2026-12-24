//! crates.io Search: crates, and the symbols of one crate from its docs.rs index page.
use crate::kit::{self, lock, Found, Spec};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PER_PAGE: u64 = 100;
/// The index page of the largest crates, such as windows-sys, is about 25 MB.
const INDEX_LIMIT: usize = 40 * 1024 * 1024;
const SPEC: Spec = Spec {
    title: "Search Crates",
    placeholder: "Search for a crate",
    hint: "Type a crate name or what it does, such as serde",
};

fn read(reply: &Value, page: u64) -> Result<Found, String> {
    let crates = reply["crates"].as_array().ok_or("crates.io returned an unexpected answer")?;
    let rows = crates
        .iter()
        .filter(|found| !ui::text(found, "name").is_empty())
        .map(|found| {
            let version = found["max_stable_version"].as_str().unwrap_or_else(|| ui::text(found, "max_version"));
            json!({
                "name": kit::line(found, "name", 100), "version": ui::clean_line(version, 100),
                "about": kit::line(found, "description", 600), "downloads": found["downloads"].as_u64().unwrap_or_default(),
                "documentation": found["documentation"], "homepage": found["homepage"], "repository": found["repository"],
            })
        })
        .collect();
    Ok(Found { rows, more: page * PER_PAGE < reply["meta"]["total"].as_u64().unwrap_or_default() })
}

async fn fetch(query: &str, page: u64) -> Result<Found, String> {
    if query.is_empty() {
        return Ok(Found { rows: vec![], more: false });
    }
    let (number, size) = (page.to_string(), PER_PAGE.to_string());
    let url = kit::address("https://crates.io/api/v1/crates", &[("page", &number), ("per_page", &size), ("q", query)]);
    web::Request::get(url).timeout(20).json().await.and_then(|reply| read(&reply, page))
}

async fn search(state: &mut Value) {
    let found = fetch(ui::text(state, "query"), 1).await;
    kit::keep(state, found);
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let first = ui::text(state, "first").to_owned();
    let rows = kit::list(&state["rows"])
        .iter()
        .map(|found| {
            let (name, version) = (ui::text(found, "name"), ui::text(found, "version"));
            // The names are the values of the "Default Open Action" setting.
            let mut offered: Vec<(&str, String)> = vec![
                ("copyToClipboard", view.action("Copy Dependency Line", "copy", format!("{name} = \"{version}\""))),
                ("viewOnCratesIo", view.action("View on crates.io", "open", format!("https://crates.io/crates/{}", kit::path(name)))),
            ];
            for (id, title, key) in [
                ("openCrateDocumentation", "Open Crate Documentation", "documentation"),
                ("openHomepage", "Open Homepage", "homepage"),
                ("openRepository", "Open Repository", "repository"),
            ] {
                if let Some(target) = web::safe_link(ui::text(found, key)) {
                    offered.push((id, view.action(title, "open", target)));
                }
            }
            offered.push(("viewSymbols", view.action("View Symbols", "symbols", json!({"name": name, "version": version}))));
            // The chosen action leads; a crate without that link falls back to the usual order.
            offered.sort_by_key(|(id, _)| *id != first);
            let actions = offered.into_iter().map(|(_, id)| id).collect();
            let downloads = format!("{} downloads", kit::compact(found["downloads"].as_u64().unwrap_or_default()));
            kit::row(name, "raycast-Box", name, ui::text(found, "about"), &[&format!("v{version}"), &downloads], actions)
        })
        .collect();
    let sections = kit::rows_for(state, rows);
    kit::results(view, state, &SPEC, sections, json!({}))
}

// ---------------------------------------------------------------- Symbols

struct Symbol {
    category: String,
    name: String,
    href: String,
}

struct Index {
    key: String,
    /// The folder on docs.rs that the links start from.
    base: String,
    symbols: Vec<Symbol>,
}

/// The indexes opened lately. One can hold two hundred thousand names.
static INDEXES: Mutex<Vec<Arc<Index>>> = Mutex::new(Vec::new());

/// Reads the headings and links of rustdoc's "all items" page. The page can be 25 MB, so it is
/// scanned for its few fixed shapes instead of being built as a document.
fn read_index(page: &str) -> Vec<Symbol> {
    let start = page.find("id=\"main-content\"").or_else(|| page.find("id=\"main\"")).unwrap_or(page.len());
    let (mut rest, mut category, mut found) = (&page[start..], String::new(), vec![]);
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        let Some(end) = rest.find('>') else { break };
        let (tag, after) = (&rest[1..end], &rest[end + 1..]);
        rest = after;
        if tag == "h3" || tag.starts_with("h3 ") {
            if let Some(close) = after.find("</h3>") {
                category = kit::plain(&after[..close], 100);
                rest = &after[close..];
            }
        } else if tag.starts_with("a ") && !category.is_empty() {
            let href = tag.split_once("href=\"").and_then(|(_, t)| t.split_once('"')).map(|(href, _)| href);
            if let (Some(href), Some(close)) = (href.filter(|h| relative(h)), after.find("</a>")) {
                let name = kit::plain(&after[..close], 400);
                if !name.is_empty() {
                    found.push(Symbol { category: category.clone(), name, href: href.into() });
                }
                rest = &after[close..];
            }
        } else if tag == "/section" {
            break;
        }
    }
    found
}

/// Only pages below the crate's own folder.
fn relative(href: &str) -> bool {
    href.ends_with(".html") && !href.starts_with('/') && !href.contains("..") && !href.contains([':', '"', '<', '\\'])
}

async fn index_page(base: &str) -> Result<web::Reply, String> {
    web::Request::get(format!("{base}all.html")).limit(INDEX_LIMIT).timeout(60).send().await
}

async fn index(name: &str, version: &str, fresh: bool) -> Result<Arc<Index>, String> {
    let key = format!("{name}@{version}");
    if !fresh {
        if let Some(known) = lock(&INDEXES).iter().find(|i| i.key == key) {
            return Ok(known.clone());
        }
    }
    let root = format!("https://docs.rs/{}/{}/", kit::path(name), sdk::encode_component(version));
    let mut base = format!("{root}{}/", kit::path(&name.replace('-', "_")));
    let mut reply = index_page(&base).await?;
    if reply.status == 404 {
        // The library inside a crate can have another name: md-5 contains md5. The crate's
        // front page redirects to it.
        let front = web::Request::get(&root).send().await?;
        let target = front.header("location").unwrap_or_default().trim_end_matches("index.html").trim_end_matches('/');
        let library = target.rsplit('/').next().unwrap_or_default();
        let usable = !library.is_empty() && library.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if (300..400).contains(&front.status) && usable {
            base = format!("{root}{library}/");
            reply = index_page(&base).await?;
        }
    }
    if reply.status == 404 {
        return Err(format!("docs.rs has no documentation for {name} {version}"));
    }
    let page = reply.success()?.text();
    let read = tokio::task::spawn_blocking(move || read_index(&page)).await;
    let symbols = read.map_err(|_| "The documentation index could not be read")?;
    let found = Arc::new(Index { key: key.clone(), base, symbols });
    let mut known = lock(&INDEXES);
    known.retain(|i| i.key != key);
    known.push(found.clone());
    if known.len() > 4 {
        known.remove(0);
    }
    Ok(found)
}

/// "Type Aliases" holds a "Type Alias".
fn singular(category: &str) -> &str {
    category.strip_suffix("ses").map_or_else(|| category.strip_suffix('s').unwrap_or(category), |_| &category[..category.len() - 2])
}

async fn symbols(state: &mut Value, fresh: bool) -> Value {
    let (name, version) = (ui::text(state, "crate").to_owned(), ui::text(state, "version").to_owned());
    let mut view = ui::View::default();
    let title = format!("{name} {version}");
    let index = match index(&name, &version, fresh).await {
        Ok(index) => index,
        Err(reason) => {
            let problem = ui::empty("List.EmptyView", "Could not load the symbols", &reason, &[]);
            return kit::sublist(view, state, &title, false, vec![problem], json!({}));
        }
    };
    let mut categories: Vec<&str> = vec![];
    for symbol in &index.symbols {
        if !categories.contains(&symbol.category.as_str()) {
            categories.push(&symbol.category);
        }
    }
    let chosen = Some(ui::text(state, "category")).filter(|c| categories.contains(c)).unwrap_or_default().to_owned();
    let options = std::iter::once(("", "All")).chain(categories.iter().map(|c| (*c, *c)));
    let picker = view.dropdown("Category", &chosen, "category", options);
    let filter = ui::text(state, "filter").to_owned();
    let limit = kit::shown(state);
    let mut found: Vec<&Symbol> = index
        .symbols
        .iter()
        .filter(|s| (chosen.is_empty() || s.category == chosen) && kit::matches(&filter, &[&s.name]))
        .collect();
    let total = found.len();
    let short = |s: &Symbol| s.name.rsplit("::").next().unwrap_or_default().to_lowercase();
    if !filter.is_empty() {
        // The name itself before longer names, within each category.
        let wanted = filter.to_lowercase();
        let place = |s: &Symbol| categories.iter().position(|c| *c == s.category);
        found.sort_by_key(|s| (place(s), short(s) != wanted, !short(s).starts_with(&wanted)));
    }
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for symbol in found.into_iter().take(limit) {
        let actions = vec![
            view.action("Open in docs.rs", "open", format!("{}{}", index.base, symbol.href)),
            view.action("Copy Symbol Name", "copy", symbol.name.rsplit("::").next().unwrap_or_default()),
            view.action("Copy Full Name", "copy", symbol.name.as_str()),
        ];
        let own = symbol.name.rsplit("::").next().unwrap_or_default();
        let id = format!("{}/{}", symbol.category, symbol.href);
        let parent = if own == symbol.name { "" } else { symbol.name.as_str() };
        let row = kit::row(&id, "raycast-Code", own, parent, &[singular(&symbol.category)], actions);
        match sections.last_mut().filter(|(category, _)| *category == symbol.category) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((symbol.category.clone(), vec![row])),
        }
    }
    let children = sections.into_iter().map(|(category, rows)| ui::section(&category, rows)).collect();
    let props = json!({"searchBarPlaceholder": "Filter symbols by name", "searchBarAccessory": picker});
    kit::sublist(view, state, &title, total > limit, children, props)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if let Some(first) = payload["preferences"]["defaultOpenAction"].as_str() {
        state["first"] = json!(first);
    }
    if kit::above(op, state) && op != kit::ACT {
        return Ok(if kit::narrow(op, payload, state) { symbols(state, false).await } else { sdk::unchanged() });
    }
    if kit::typing(op, payload, state).await {
        search(state).await;
        return Ok(draw(state));
    }
    match op {
        kit::MORE => {
            let next = kit::next_page(state);
            let found = fetch(ui::text(state, "query"), next).await?;
            kit::append(state, found, "name");
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            let above = kit::above(op, state);
            match verb.as_str() {
                "symbols" => {
                    (state["crate"], state["version"]) = (data["name"].clone(), data["version"].clone());
                    state["category"] = json!("");
                    kit::enter(state, "symbols");
                    return Ok(symbols(state, false).await);
                }
                "category" => {
                    state["category"] = json!(ui::text(&payload["formValues"], "value"));
                    state["shown"] = json!(kit::PAGE);
                    return Ok(symbols(state, false).await);
                }
                "refresh" if above => return Ok(symbols(state, true).await),
                "refresh" => search(state).await,
                _ => state["screen"] = json!("list"),
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r##"<nav><h3><a href="#structs">Crate Items</a></h3></nav><section id="main-content" class="content">
        <h1>List of all items</h1><h3 id="structs">Structs</h3><ul class="all-items"><li><a href="struct.Chain.html">Chain</a></li>
        <li><a href="de/struct.Error.html">de::Error&lt;T&gt;</a></li><li><a href="../../evil.html">Up</a></li>
        <li><a href="https://evil.org/x.html">Out</a></li></ul><h3 id="types">Type Aliases</h3>
        <ul><li><a href="type.Result.html">Result</a></li></ul></section><a href="footer.html">Footer</a>"##;

    #[test]
    fn the_index_page_is_read() {
        let found: Vec<_> = read_index(PAGE).into_iter().map(|s| (s.category, s.name, s.href)).collect();
        let expected = [("Structs", "Chain", "struct.Chain.html"), ("Structs", "de::Error<T>", "de/struct.Error.html"),
            ("Type Aliases", "Result", "type.Result.html")];
        assert_eq!(found, expected.map(|(a, b, c)| (a.to_owned(), b.to_owned(), c.to_owned())));
        for odd in ["", "<", "id=\"main-content\"", "id=\"main-content\"><h3>\u{0434}", "id=\"main-content\"><h3>A</h3><a href=\"x.html\">\u{1F40D}"] {
            assert!(read_index(odd).is_empty(), "{odd}");
        }
    }

    #[test]
    fn categories_have_a_singular() {
        for (many, one) in [("Structs", "Struct"), ("Type Aliases", "Type Alias"), ("Macros", "Macro"), ("Keyword", "Keyword"), ("", "")] {
            assert_eq!(singular(many), one);
        }
    }

    #[test]
    fn a_stable_version_is_preferred() {
        let found = read(&json!({"crates": [{"name": "a", "max_version": "2.0.0-rc.1", "max_stable_version": "1.0.0"},
            {"name": "b", "max_version": "0.1.0-alpha", "max_stable_version": null}], "meta": {"total": 101}}), 1).unwrap();
        assert_eq!((&found.rows[0]["version"], &found.rows[1]["version"]), (&json!("1.0.0"), &json!("0.1.0-alpha")));
        assert!(found.more && read(&json!({"errors": []}), 1).is_err());
    }
}
