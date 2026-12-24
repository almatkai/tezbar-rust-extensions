//! Fumadocs: the page tree of documentation sites made with Fumadocs, and the list of such sites.
use crate::{
    docs::{self, Listing, Step},
    html::{self, Token},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const LIMIT: usize = 16 * 1024 * 1024;
const MAX_SOURCES: usize = 100;
const DEFAULTS: [(&str, &str); 5] = [
    ("Framework", "https://www.fumadocs.dev/docs"),
    ("Fumadocs UI", "https://www.fumadocs.dev/docs/ui"),
    ("Fumadocs Core", "https://www.fumadocs.dev/docs/headless"),
    ("Fumadocs MDX", "https://www.fumadocs.dev/docs/mdx"),
    ("Fumadocs CLI", "https://www.fumadocs.dev/docs/cli"),
];

// --- Page tree -------------------------------------------------------------------------------

/// Pages of one site, gathered in the order of its side menu.
struct Pages {
    base: Url,
    found: Vec<Value>,
    seen: HashSet<String>,
}

impl Pages {
    /// Adds a page of the same site. Links to other sites in the menu are not documentation.
    fn add(&mut self, title: &str, href: &str, section: &str, about: &str) {
        let Ok(url) = self.base.join(href.split('#').next().unwrap_or_default()) else { return };
        let is_own = matches!(url.scheme(), "http" | "https") && url.host_str() == self.base.host_str();
        if href.is_empty() || !is_own || !self.seen.insert(url.path().trim_end_matches('/').to_owned()) {
            return;
        }
        let last = url.path().trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        let title = if title.is_empty() { docs::title_case(last) } else { title.to_owned() };
        self.found.push(json!({
            "title": title, "section": section, "keywords": url.path(), "text": about, "url": url.as_str(),
        }));
    }

    fn walk(&mut self, nodes: &Value, path: &str) {
        let mut section = path.to_owned();
        let join = |name: String| match (path.is_empty(), name.is_empty()) {
            (true, _) => name,
            (_, true) => path.to_owned(),
            _ => format!("{path} \u{203a} {name}"),
        };
        for node in docs::list(nodes) {
            let name = label(&node["name"]);
            if node["children"].is_array() {
                let inside = join(name);
                let index = &node["index"];
                self.add(&label(&index["name"]), ui::text(index, "url"), &inside, &label(&index["description"]));
                self.walk(&node["children"], &inside);
            } else if node["type"] == "separator" {
                section = join(name);
            } else {
                self.add(&name, ui::text(node, "url"), &section, &label(&node["description"]));
            }
        }
    }
}

/// Text of a name, which may be a piece of page markup: `["$", "code", null, {"children": "x"}]`.
fn label(name: &Value) -> String {
    fn collect(value: &Value, out: &mut String) {
        match value {
            // "$L1a" and the like stand for something sent elsewhere in the page.
            Value::String(text) if !text.starts_with('$') => out.push_str(text),
            Value::Array(parts) if parts.first().is_some_and(|p| p == "$") => {
                if let Some(content) = parts.get(3) {
                    collect(&content["children"], out);
                }
            }
            Value::Array(parts) => parts.iter().for_each(|part| collect(part, out)),
            _ => {}
        }
    }
    let mut out = String::new();
    collect(name, &mut out);
    ui::clean_line(&out, 200)
}

/// The data that the page carries for its scripts, joined from its pieces.
fn payload(page: &str) -> String {
    let mut out = String::new();
    for piece in page.split("self.__next_f.push([1,").skip(1) {
        if let Ok(text) = String::deserialize(&mut serde_json::Deserializer::from_str(piece)) {
            out.push_str(&text);
        }
    }
    out
}

/// The first page tree in the data. Later mentions only refer to it.
fn tree(data: &str) -> Option<Value> {
    data.split("\"tree\":").skip(1).filter(|rest| rest.starts_with('{')).find_map(|rest| {
        let tree = Value::deserialize(&mut serde_json::Deserializer::from_str(rest)).ok()?;
        (!docs::list(&tree["children"]).is_empty()).then_some(tree)
    })
}

fn contains(node: &Value, base: &Url) -> bool {
    let is_it = |url: &str| !url.is_empty() && base.join(url).is_ok_and(|url| same_page(&url, base));
    is_it(ui::text(node, "url")) || is_it(ui::text(&node["index"], "url")) || docs::list(&node["children"]).iter().any(|child| contains(child, base))
}

fn same_page(a: &Url, b: &Url) -> bool {
    a.host_str() == b.host_str() && a.path().trim_end_matches('/') == b.path().trim_end_matches('/')
}

/// A site with several parts marks each as a root. The innermost one with this page is meant.
fn part<'a>(node: &'a Value, base: &Url) -> Option<&'a Value> {
    for child in docs::list(&node["children"]).iter().filter(|child| contains(child, base)) {
        if let Some(inner) = part(child, base) {
            return Some(inner);
        }
        if !child["root"].is_null() && child["root"] != false {
            return Some(child);
        }
    }
    None
}

/// The links of the side menu, for sites that do not send their tree. A paragraph is a heading.
fn side_menu(page: &str, pages: &mut Pages) {
    let menu = html::inner(page, |tag| tag.attr("id").as_deref() == Some("nd-sidebar"))
        .or_else(|| html::inner(page, |tag| tag.attr("data-radix-scroll-area-viewport").is_some()));
    let (mut section, mut text) = (String::new(), String::new());
    let mut link: Option<String> = None;
    for token in html::tokens(menu.unwrap_or_default()) {
        match token {
            Token::Open(tag) if tag.name == "a" => {
                link = tag.attr("href");
                text.clear();
            }
            Token::Open(tag) if tag.name == "p" && link.is_none() => text.clear(),
            Token::Text(raw) => text.push_str(&html::decode(raw)),
            Token::Close(name) if name == "a" => {
                if let Some(href) = link.take() {
                    pages.add(&ui::clean_line(&text, 200), &href, &section, "");
                }
            }
            Token::Close(name) if name == "p" && link.is_none() => section = ui::clean_line(&text, 200),
            _ => {}
        }
    }
}

fn navigation(page: &str, base: &Url) -> Vec<Value> {
    let mut pages = Pages { base: base.clone(), found: vec![], seen: HashSet::new() };
    if let Some(tree) = tree(&payload(page)) {
        let part = part(&tree, base).unwrap_or(&tree);
        pages.add(&label(&part["index"]["name"]), ui::text(&part["index"], "url"), "", "");
        pages.walk(&part["children"], "");
    }
    if pages.found.is_empty() {
        side_menu(page, &mut pages);
    }
    docs::group(&mut pages.found);
    pages.found
}

async fn load(url: &str) -> Result<Vec<Value>, String> {
    let base = Url::parse(url).map_err(|_| "This source has no valid URL. Delete it and add it again.")?;
    let mut request = web::Request::get(url).limit(LIMIT).timeout(15).follow();
    // The user may add a site on their own network, which often has no certificate.
    if base.scheme() == "http" {
        request = request.allow_http();
    }
    let reply = request.send().await?;
    if matches!(reply.status, 401 | 403 | 429) {
        return Err(format!("This site refused the request (HTTP {}). It may need a sign-in or limit requests.", reply.status));
    }
    let page = reply.success()?.text();
    let found = tokio::task::spawn_blocking(move || navigation(&page, &base)).await.map_err(|_| "The page could not be read")?;
    if found.is_empty() {
        return Err("No Fumadocs side menu was found on this page. Check that the URL is a documentation page.".into());
    }
    Ok(found)
}

// --- Sources ---------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct Source {
    name: String,
    url: String,
    visible: bool,
}

fn defaults() -> Vec<Source> {
    DEFAULTS.iter().map(|(name, url)| Source { name: (*name).into(), url: (*url).into(), visible: true }).collect()
}

fn read(store: &Value) -> Vec<Source> {
    let Some(saved) = store["sources"].as_array() else { return defaults() };
    let source = |s: &Value| Source { name: ui::text(s, "name").into(), url: ui::text(s, "url").into(), visible: s["isVisible"] != false };
    saved.iter().map(source).filter(|s| !s.name.is_empty()).collect()
}

fn write(sources: &[Source]) -> Value {
    let row = |s: &Source| json!({"name": s.name, "url": s.url, "isVisible": s.visible});
    json!({"sources": sources.iter().map(row).collect::<Vec<_>>()})
}

async fn sources(ctx: &ExtensionContext) -> Result<Vec<Source>, String> {
    let store = sdk::read_store(ctx, "sources").await;
    store.map(|store| read(&store)).map_err(|_| "The list of sources could not be read".into())
}

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Source>) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, "sources", move |store| {
        let mut sources = read(store);
        edit(&mut sources)?;
        *store = write(&sources);
        Ok(())
    })
    .await
    .map(drop)
}

/// Checks a new source and gives its URL in full form.
fn checked(name: &str, url: &str, known: &[Source]) -> Result<Source, String> {
    let (name, url) = (ui::clean_line(name, 100), url.trim());
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    let url = web::safe_link(url).filter(|url| url.len() <= 2000).ok_or("Enter a full URL, for example https://example.com/docs")?;
    if known.iter().any(|s| s.name.to_lowercase() == name.to_lowercase()) {
        return Err("A source with this name already exists".into());
    }
    if known.len() >= MAX_SOURCES {
        return Err("The list is full. Delete a source first.".into());
    }
    Ok(Source { name, url, visible: true })
}

/// Name of the store for the pages of a site (FNV-1a).
fn store_name(url: &str) -> String {
    let hash = url.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
    format!("nav-{hash:016x}")
}

// --- Search ----------------------------------------------------------------------------------

async fn search(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, _) if verb == "source" => {
            state["source"] = docs::chosen(payload).into();
            state["shown"] = docs::PAGE.into();
            docs::remember(ctx, "source", docs::chosen(payload)).await?;
            false
        }
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    if op == "extension:run-command" {
        state["source"] = docs::remembered(ctx, "source").await.into();
    }
    let visible: Vec<Source> = sources(ctx).await?.into_iter().filter(|s| s.visible).collect();
    let mut view = ui::View::default();
    let Some(source) = visible.iter().find(|s| s.name == ui::text(state, "source")).or(visible.first()) else {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let help = "All sources are hidden or deleted. Show or add one with the command Manage Documentation Sources.";
        let empty = ui::empty("List.EmptyView", "No documentation sources", help, &[refresh]);
        let root = ui::node("List", json!({"searchBarPlaceholder": "Search documentation", "filtering": false}), vec![empty]);
        return Ok(view.finish(state, "Fumadocs", root));
    };
    let placeholder = format!("Search {}", source.name);
    let choices = visible.iter().map(|s| (s.name.as_str(), s.name.as_str()));
    let mut listing = Listing {
        title: "Fumadocs",
        placeholder: &placeholder,
        nothing: "No pages",
        dropdown: Some(view.dropdown("Documentation", &source.name, "source", choices)),
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, &store_name(&source.url), force, load(&source.url)).await {
        Ok(loaded) => loaded,
        Err(reason) => return Ok(docs::show_failure(view, state, listing, &reason, &source.url)),
    };
    listing.warning = loaded.warning;
    Ok(docs::show_list(view, state, listing, docs::list(&loaded.data), |view, page| {
        let url = ui::text(page, "url");
        let actions = view.link_actions("Open in Browser", "Copy URL", url);
        ui::list_item(url, ui::text(page, "title"), ui::text(page, "text"), None, actions)
    }))
}

// --- Manage sources --------------------------------------------------------------------------

fn show_form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let submit = view.submit("Add Documentation", "save", Value::Null);
    let back = view.callback("back", Value::Null);
    let field = |id: &str, title: &str, hint: &str| {
        ui::node("Form.TextField", json!({"id": id, "title": title, "placeholder": hint, "defaultValue": ""}), vec![])
    };
    let fields = vec![field("name", "Name", "My Documentation"), field("url", "URL", "https://example.com/docs")];
    let root = ui::node("Form", json!({"actionIds": [submit], "backActionId": back}), fields);
    let mut reply = view.finish(state, "Add Documentation", root);
    reply["refreshMs"] = Value::Null;
    reply
}

fn show_sources(state: &mut Value, sources: &[Source]) -> Value {
    let mut view = ui::View::default();
    let shared = vec![view.action("Add New Documentation", "add", Value::Null), view.action("Reset to Defaults", "reset", Value::Null)];
    let rows: Vec<Value> = sources.iter().map(|s| json!({"title": s.name, "subtitle": s.url, "visible": s.visible})).collect();
    let listing = Listing {
        title: "Documentation Sources",
        placeholder: "Search documentation sources",
        nothing: "No documentation sources",
        offline: true,
        shared,
        ..Listing::default()
    };
    docs::show_list(view, state, listing, &rows, |view, row| {
        let (name, url, visible) = (ui::text(row, "title"), ui::text(row, "subtitle"), row["visible"] == true);
        let toggle = if visible { "Hide Documentation" } else { "Show Documentation" };
        let actions = vec![
            view.action(toggle, "toggle", json!({"name": name, "visible": !visible})),
            view.action("Open in Browser", "open", url),
            view.action("Delete Documentation", "delete", name),
        ];
        ui::list_item(name, name, url, Some(if visible { "Visible" } else { "Hidden" }), actions)
    })
}

async fn manage(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut notice = None;
    if let Step::Verb(verb, data) = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        other => other,
    } {
        let name = data.as_str().unwrap_or_default().to_owned();
        match verb.as_str() {
            "add" => docs::push(state, json!({"page": true})),
            "save" => {
                let values = &payload["formValues"];
                let (name, url) = (ui::text(values, "name").to_owned(), ui::text(values, "url").to_owned());
                change(ctx, move |sources| {
                    sources.push(checked(&name, &url, sources)?);
                    Ok(())
                })
                .await?;
                *state = json!({"query": "", "shown": docs::PAGE});
                notice = Some("Documentation added");
            }
            "toggle" => {
                let (name, visible) = (ui::text(&data, "name").to_owned(), data["visible"] == true);
                change(ctx, move |sources| {
                    sources.iter_mut().filter(|s| s.name == name).for_each(|s| s.visible = visible);
                    Ok(())
                })
                .await?;
            }
            "delete" => {
                let detail = format!("\"{name}\" is removed from the list.");
                if !docs::confirm(ctx, "Delete this documentation source?", &detail, "Delete").await? {
                    return Ok(sdk::unchanged());
                }
                let gone = sources(ctx).await?.into_iter().find(|s| s.name == name);
                change(ctx, move |sources| {
                    sources.retain(|s| s.name != name);
                    Ok(())
                })
                .await?;
                if let Some(source) = gone {
                    // Only a copy of public pages, which is made again when needed.
                    let _ = tokio::fs::remove_dir_all(ctx.paths.data_dir.join(store_name(&source.url))).await;
                }
                notice = Some("Documentation deleted");
            }
            "reset" => {
                let detail = "Sources you added are removed and the five Fumadocs sources come back.";
                if !docs::confirm(ctx, "Reset the list of sources?", detail, "Reset").await? {
                    return Ok(sdk::unchanged());
                }
                change(ctx, |sources| {
                    *sources = defaults();
                    Ok(())
                })
                .await?;
                notice = Some("Sources reset");
            }
            _ => return Ok(sdk::unchanged()),
        }
    }
    if state["screen"].is_object() {
        return Ok(show_form(state));
    }
    let mut reply = show_sources(state, &sources(ctx).await?);
    if let Some(title) = notice {
        reply["effects"] = json!([{"kind": "toast", "style": "success", "title": title, "message": ""}]);
    }
    Ok(reply)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "manage-docs" { manage(ctx, op, payload, state).await } else { search(ctx, op, payload, state).await }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    fn short(found: &[Value]) -> Vec<String> {
        found.iter().map(|p| ["section", "title", "url"].map(|k| ui::text(p, k)).join("|")).collect()
    }

    fn page_with(tree: &Value) -> String {
        let data = format!("1:\"$Sreact\"\n2:[\"$\",\"$L3\",null,{{\"tree\":\"$7:props\"}}]\n3:{{\"tree\":{tree},\"x\":1}}");
        let middle = data.char_indices().map(|(at, _)| at).nth(60).unwrap();
        let piece = |text: &str| format!("<script>self.__next_f.push([1,{}])</script>", json!(text));
        format!("<script>self.__next_f.push([0])</script>{}{}", piece(&data[..middle]), piece(&data[middle..]))
    }

    #[test]
    fn the_part_with_the_source_page_is_listed() {
        let page = |name: Value, url: &str| json!({"type": "page", "name": name, "url": url, "description": "About"});
        let tree = json!({"type": "root", "name": "Docs", "children": [
            {"type": "folder", "name": "Framework", "root": "framework", "children": [page(json!("Start"), "/docs")]},
            {"type": "folder", "name": "UI", "root": true, "index": page(json!("Overview"), "/docs/ui"), "children": [
                "$1a",
                page(json!(["$", "code", null, {"children": ["use", "X"]}]), "/docs/ui/x"),
                {"type": "separator", "name": "Parts"},
                {"type": "folder", "name": "Layouts", "index": page(json!("Layouts"), "/docs/ui/layouts"), "children": [
                    page(json!("Docs \u{1f642}"), "/docs/ui/layouts/docs"), page(json!("again"), "/docs/ui/layouts")]},
                page(json!("$L9"), "/docs/ui/no-name"),
                page(json!("Away"), "https://other.example/docs"),
            ]},
        ]});
        let html = page_with(&tree);
        assert_eq!(
            short(&navigation(&html, &url("https://f.example/docs/ui/"))),
            [
                "|Overview|https://f.example/docs/ui",
                "|useX|https://f.example/docs/ui/x",
                "Layouts|Layouts|https://f.example/docs/ui/layouts",
                "Layouts|Docs \u{1f642}|https://f.example/docs/ui/layouts/docs",
                "Parts|No Name|https://f.example/docs/ui/no-name",
            ]
        );
        assert_eq!(navigation(&html, &url("https://f.example/docs")).len(), 1);
        // A page outside every part gives the whole tree.
        assert_eq!(navigation(&html, &url("https://f.example/")).len(), 6);
    }

    #[test]
    fn a_plain_side_menu_is_read_too() {
        let html = "<nav><a href=/x>x</a></nav><aside id=\"nd-sidebar\"><p>Intro &amp; more</p><a href=\"/docs/a\">A <b>b</b></a>\
            <a href=\"https://github.com/x\">GitHub</a><p>Next</p><a href=\"/docs/b#c\"><p>B</p></a></aside>";
        assert_eq!(
            short(&navigation(html, &url("https://f.example/docs"))),
            ["Intro & more|A b|https://f.example/docs/a", "Next|B|https://f.example/docs/b"]
        );
        for odd in ["", "<p>", "self.__next_f.push([1,", "self.__next_f.push([1,\"\\\"tree\\\":{\"])", "self.__next_f.push([1,\"\\\"tree\\\":{}\"])"] {
            assert!(navigation(odd, &url("https://f.example/docs")).is_empty());
        }
    }

    #[test]
    fn new_sources_are_checked() {
        let known = defaults();
        assert_eq!(checked(" \u{414}\u{43e}\u{43a}\u{438} ", " https://a.example/docs ", &known).unwrap().name, "\u{414}\u{43e}\u{43a}\u{438}");
        for (name, url) in [("", "https://a.example"), ("A", ""), ("A", "example.com"), ("A", "file:///x"), ("fumadocs ui", "https://a.example")] {
            assert!(checked(name, url, &known).is_err(), "{name} {url}");
        }
        assert_eq!(read(&write(&known)), known);
        assert_eq!(read(&json!({"sources": []})), []);
        assert_eq!(read(&Value::Null), known);
    }
}
