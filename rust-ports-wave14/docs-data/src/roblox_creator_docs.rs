//! Roblox Creator Docs. The site publishes a plain list of its pages and of the engine API,
//! a search that also knows methods and properties, and every page as Markdown.
use crate::shared::{self, Memory, Place, ACT, DAY, REFRESH, RUN, SEARCH, TYPING_PAUSE};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const HOST: &str = "https://create.roblox.com";
const ENGINE: &str = "/docs/reference/engine/llms.txt";
const GUIDES: &str = "/docs/llms.txt";
const SHOWN: usize = 50;
const PAGE_LIMIT: usize = 250 * 1024;

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    title: String,
    /// The page's address without the host and the `.md` ending, with the member after `#`.
    path: String,
    kind: String,
    about: String,
}

impl Entry {
    fn url(&self) -> String {
        format!("{HOST}{}", self.path)
    }

    fn as_value(&self) -> Value {
        json!({"title": self.title, "path": self.path, "kind": self.kind, "about": self.about})
    }

    fn from_value(value: &Value) -> Self {
        let text = |key: &str| ui::text(value, key).to_owned();
        Self { title: text("title"), path: text("path"), kind: text("kind"), about: text("about") }
    }
}

// ---------------------------------------------------------------- The list of pages

static INDEX: Memory<Vec<Entry>> = Memory::new();

/// `/docs/en-us/parts.md#Size` as `/docs/parts#Size`; `None` for anything that is not a page.
fn page_path(address: &str) -> Option<String> {
    let path = address.strip_prefix(HOST).unwrap_or(address);
    let (page, member) = path.split_once('#').unwrap_or((path, ""));
    let page = page.strip_prefix("/docs/")?;
    let page = page.strip_prefix("en-us/").unwrap_or(page);
    let page = page.strip_suffix(".md").unwrap_or(page);
    let plain = |text: &str| text.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./%".contains(&b)) && !text.contains("..");
    if page.is_empty() || page.len() > 300 || !plain(page) || !plain(member) {
        return None;
    }
    let anchor = if member.is_empty() { String::new() } else { format!("#{member}") };
    Some(format!("/docs/{page}{anchor}"))
}

/// Reads the lines `- [Title](/docs/page.md): what it is` below the headings that `kind` names.
fn read_list(text: &str, kind: &dyn Fn(&str) -> Option<String>) -> Vec<Entry> {
    let mut section = None;
    let mut found = vec![];
    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            section = kind(heading.split(" (").next().unwrap_or(heading).trim());
            continue;
        }
        let Some(kind) = &section else { continue };
        let Some((title, rest)) = line.strip_prefix("- [").and_then(|line| line.split_once("](")) else { continue };
        let Some((address, about)) = rest.split_once(')') else { continue };
        let Some(path) = page_path(address) else { continue };
        found.push(Entry {
            title: ui::clean_line(&title.replace('`', ""), 200),
            path,
            kind: kind.clone(),
            about: plain_references(about.trim_start_matches(':')),
        });
    }
    found
}

fn engine_kind(heading: &str) -> Option<String> {
    let kind = match heading {
        "Classes" => "Class",
        "Datatypes" => "Datatype",
        "Enums" => "Enum",
        "Globals" => "Globals",
        "Libraries" => "Library",
        _ => return None,
    };
    Some(kind.into())
}

fn guide_kind(heading: &str) -> Option<String> {
    let skipped = heading.starts_with("For Code Agents") || heading.starts_with("Optional");
    (!skipped).then(|| ui::clean_line(heading, 80))
}

/// The site writes references as `Class.Tween|Tweens`; people read "Tweens".
fn plain_references(text: &str) -> String {
    let mut out = String::new();
    for (index, part) in text.split('`').enumerate() {
        if index % 2 == 0 {
            out.push_str(part);
            continue;
        }
        let shown = part.split_once('|').map_or(part, |(_, label)| label);
        let shown = ["Class.", "Datatype.", "Library.", "Global."].iter().find_map(|p| shown.strip_prefix(p)).unwrap_or(shown);
        out.push_str(shown);
    }
    ui::clean_line(&out, 600)
}

fn is_list(bytes: &[u8]) -> bool {
    String::from_utf8_lossy(bytes).contains("](/docs/")
}

async fn index(ctx: &ExtensionContext, force: bool) -> Result<shared::Loaded<Vec<Entry>>, String> {
    let key = ctx.paths.data_dir.display().to_string();
    INDEX
        .load(&key, force, async {
            let load = |path: &'static str| {
                let request = web::Request::get(format!("{HOST}{path}")).follow().timeout(30);
                shared::fetch(ctx, Place { folder: "lists", name: path, max_age: DAY }, force, request, is_list)
            };
            let (engine, guides) = tokio::join!(load(ENGINE), load(GUIDES));
            let mut notice = None;
            let mut found: Vec<Entry> = vec![];
            let mut problem = String::new();
            for (part, kind) in [(engine, engine_kind as fn(&str) -> Option<String>), (guides, guide_kind)] {
                match part {
                    Ok(stored) => {
                        notice = notice.or(stored.notice);
                        found.extend(read_list(&String::from_utf8_lossy(&stored.bytes), &kind));
                    }
                    Err(reason) => {
                        notice = Some(format!("A part of the docs is missing. {reason}"));
                        problem = reason;
                    }
                }
            }
            if found.is_empty() {
                return Err(if problem.is_empty() { "The list of pages is empty".into() } else { problem });
            }
            let mut seen = HashSet::new();
            found.retain(|entry| seen.insert(entry.path.clone()));
            Ok((found, notice))
        })
        .await
}

// ---------------------------------------------------------------- Search

/// Asks the site's search, which also finds methods, properties and events.
async fn ask_site(query: &str) -> Result<Vec<Entry>, String> {
    let url = format!("{HOST}/docs/api/search?q={}", sdk::encode_component(query));
    let answer = web::Request::get(url).follow().timeout(8).json().await?;
    let results = answer["results"].as_array().ok_or("The site's search sent an unknown answer")?;
    Ok(results.iter().filter_map(site_result).collect())
}

fn site_result(result: &Value) -> Option<Entry> {
    let path = page_path(ui::text(result, "url"))?;
    let title = ui::clean_line(ui::text(result, "title"), 200);
    let kind = match path.strip_prefix("/docs/reference/engine/").and_then(|rest| rest.split('/').next()) {
        Some(_) if path.contains('#') => "Member",
        Some("classes") => "Class",
        Some("datatypes") => "Datatype",
        Some("enums") => "Enum",
        Some("globals") => "Globals",
        Some("libraries") => "Library",
        _ => "Guide",
    };
    (!title.is_empty()).then(|| Entry { title, path, kind: kind.into(), about: plain_references(ui::text(result, "summary")) })
}

fn score(entry: &Entry, query: &str) -> Option<i64> {
    let title = entry.title.to_lowercase();
    let words = |text: &str| query.split_whitespace().all(|word| text.contains(word));
    let base = if title == query {
        2000
    } else if title.starts_with(query) {
        1000
    } else if title.contains(query) {
        600
    } else if words(&title) {
        400
    } else if words(&entry.about.to_lowercase()) {
        200
    } else if words(&format!("{title} {}", entry.kind.to_lowercase())) {
        100
    } else {
        return None;
    };
    let main = match entry.kind.as_str() {
        "Class" => 150,
        "Datatype" | "Enum" | "Library" | "Globals" => 100,
        "Member" => 50,
        _ => 0,
    };
    Some(base + main - title.chars().count().min(90) as i64)
}

fn matches(pages: &[Entry], site: &[Entry], query: &str) -> Vec<Entry> {
    let query = query.to_lowercase();
    let own = pages.iter().filter_map(|entry| Some((score(entry, &query)?, entry)));
    // The site also finds pages by meaning. Those follow, in the site's order.
    let theirs = site.iter().enumerate().map(|(at, entry)| (score(entry, &query).unwrap_or(90 - at.min(90) as i64), entry));
    let mut found: Vec<(i64, &Entry)> = own.chain(theirs).collect();
    found.sort_by_key(|(score, _)| -score);
    let mut seen = HashSet::new();
    found.retain(|(_, entry)| seen.insert(&entry.path));
    found.into_iter().take(SHOWN).map(|(_, entry)| entry.clone()).collect()
}

async fn search_site(state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    if query.chars().count() < 2 {
        state["site"] = json!([]);
        state["siteError"] = Value::Null;
        return;
    }
    match ask_site(&query).await {
        Ok(found) => {
            state["site"] = found.iter().map(Entry::as_value).collect();
            state["siteError"] = Value::Null;
        }
        Err(reason) => {
            state["site"] = json!([]);
            state["siteError"] = json!(reason);
        }
    }
}

// ---------------------------------------------------------------- Screens

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut force = false;
    match op {
        RUN => {
            *state = json!({"query": shared::typed(payload), "open": null, "detail": true});
            search_site(state).await;
        }
        SEARCH => {
            let query = shared::typed(payload);
            tokio::time::sleep(TYPING_PAUSE).await;
            state["query"] = json!(query);
            state["open"] = Value::Null;
            search_site(state).await;
        }
        REFRESH => force = true,
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                match verb.as_str() {
                    "show" => state["open"] = data,
                    "back" => state["open"] = Value::Null,
                    "refresh" => force = true,
                    "detail" => state["detail"] = json!(state["detail"] != true),
                    "clear" => {
                        shared::forget(ctx, "lists").await;
                        shared::forget(ctx, "pages").await;
                        INDEX.clear();
                        force = true;
                    }
                    _ => {
                        if let Some(done) = shared::common(ctx, &verb, &data).await {
                            return done;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    if state["open"].is_object() {
        return Ok(show(ctx, force, state).await);
    }
    if force {
        search_site(state).await;
    }
    let icons = payload["preferences"]["hideIcons"] != true;
    Ok(search(ctx, icons, force, state).await)
}

fn icon(kind: &str) -> &'static str {
    match kind {
        "Class" => "Box",
        "Datatype" | "Library" | "Globals" => "Code",
        "Enum" => "List",
        "Member" => "Gear",
        _ => "Book",
    }
}

async fn search(ctx: &ExtensionContext, icons: bool, force: bool, state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let mut view = ui::View::default();
    let loaded = match index(ctx, force).await {
        Ok(loaded) => loaded,
        Err(reason) => {
            let site = view.action("Open Creator Docs", "open", format!("{HOST}/docs"));
            let empty = shared::trouble(&mut view, "Creator Docs did not load", &reason, &[site]);
            let root = shared::search_list("List", &query, "Search the Creator Docs", vec![empty]);
            return view.finish(state, "Roblox Creator Docs", root);
        }
    };
    let mut children = vec![];
    if let Some(reason) = &loaded.notice {
        children.push(shared::stale_row(&mut view, reason));
    }
    let mut detail = false;
    if query.is_empty() {
        let ids = [
            view.action("Refresh Data", "refresh", Value::Null),
            view.action("Clear Cache & Refresh", "clear", Value::Null),
            view.action("Open Creator Docs", "open", format!("{HOST}/docs")),
        ];
        let about = format!("{} pages: engine classes, enums, libraries, guides and tutorials.", loaded.data.len());
        children.push(ui::empty("List.EmptyView", "Start Searching", &about, &ids));
    } else {
        let site: Vec<Entry> = shared::list(&state["site"]).iter().map(Entry::from_value).collect();
        let found = matches(&loaded.data, &site, &query);
        detail = state["detail"] == true && !found.is_empty();
        if found.is_empty() {
            let refresh = view.action("Refresh Data", "refresh", Value::Null);
            let error = ui::text(state, "siteError");
            let about = if error.is_empty() { "Try other words." } else { error };
            children.push(ui::empty("List.EmptyView", "No results", about, &[refresh]));
        } else {
            let rows = found.iter().map(|entry| row(&mut view, entry, icons, detail)).collect();
            children.push(ui::section("Results", rows));
            let error = ui::text(state, "siteError");
            if !error.is_empty() {
                let retry = view.action("Refresh Data", "refresh", Value::Null);
                let row = ui::list_item("site", "Methods and properties are missing", error, None, vec![retry]);
                children.push(ui::section("Site search failed", vec![row]));
            }
        }
    }
    let mut root = shared::search_list("List", &query, "Search classes, enums, methods and guides", children);
    root["props"]["isShowingDetail"] = json!(detail);
    view.finish(state, "Roblox Creator Docs", root)
}

fn row(view: &mut ui::View, entry: &Entry, icons: bool, detail: bool) -> Value {
    let url = entry.url();
    let ids = vec![
        view.action("Open in Browser", "open", url.as_str()),
        view.action("Read Page", "show", entry.as_value()),
        view.action(if detail { "Hide Detail" } else { "Show Detail" }, "detail", Value::Null),
        view.action("Copy URL", "copy", url.as_str()),
        view.action("Copy Title", "copy", entry.title.as_str()),
        view.action("Refresh Data", "refresh", Value::Null),
        view.action("Clear Cache & Refresh", "clear", Value::Null),
    ];
    let subtitle = if detail { "" } else { &entry.about };
    let mut row = ui::list_item(&entry.path, &entry.title, subtitle, Some(&entry.kind), ids);
    if icons {
        row["props"]["icon"] = json!(icon(&entry.kind));
    }
    if detail {
        let about = if entry.about.is_empty() { "No summary for this page." } else { &entry.about };
        let markdown = format!("## {}\n\n{}", ui::escape_markdown(&entry.title), ui::escape_markdown(about));
        let mut pane = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
        let parts = vec![
            shared::label("List.Item.Detail", "Type", &entry.kind),
            shared::link("List.Item.Detail", "Page", &entry.path, &url),
        ];
        pane["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), parts);
        row["children"] = json!([pane]);
    }
    row
}

fn is_markdown(bytes: &[u8]) -> bool {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]).trim_start().to_ascii_lowercase();
    !start.is_empty() && !start.starts_with("<!doctype") && !start.starts_with("<html")
}

async fn show(ctx: &ExtensionContext, force: bool, state: &mut Value) -> Value {
    let entry = Entry::from_value(&state["open"]);
    let url = entry.url();
    let (page, member) = entry.path.split_once('#').unwrap_or((&entry.path, ""));
    let request = web::Request::get(format!("{HOST}{page}.md")).follow().timeout(20);
    let place = Place { folder: "pages", name: page, max_age: 7 * DAY };
    let stored = match shared::fetch(ctx, place, force, request, is_markdown).await {
        Ok(stored) => stored,
        Err(reason) => return shared::trouble_page(ui::View::default(), state, &entry.title, &reason, &url),
    };
    let text = String::from_utf8_lossy(&stored.bytes);
    let mut markdown = stored.notice.map_or_else(String::new, |notice| format!("> {}\n\n", ui::escape_markdown(&notice)));
    markdown.push_str(&readable_page(&text, member));
    let mut view = ui::View::default();
    let ids = vec![
        view.action("Open in Browser", "open", url.as_str()),
        view.action("Copy URL", "copy", url.as_str()),
        view.action("Copy Title", "copy", entry.title.as_str()),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let metadata = vec![shared::label("Detail", "Type", &entry.kind), shared::link("Detail", "Page", "Creator Docs", &url)];
    let root = shared::page(&mut view, shared::cut(markdown, PAGE_LIMIT), ids, metadata);
    view.finish(state, &entry.title, root)
}

/// The page without its header block, or only the part about one member.
fn readable_page(text: &str, member: &str) -> String {
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let body = text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")).map_or(text, |(_, body)| body);
    let part = Some(member).filter(|m| !m.is_empty()).and_then(|member| member_section(body, member));
    let body = part.as_deref().unwrap_or(body).trim();
    // Links on the page have no host, and lead to the Markdown version.
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some((before, after)) = rest.split_once("](/") {
        let (target, tail) = after.split_once(')').unwrap_or((after, ""));
        out.push_str(before);
        out.push_str(&format!("]({HOST}/{})", target.replacen(".md", "", 1)));
        rest = tail;
    }
    out.push_str(rest);
    out
}

fn member_section(body: &str, member: &str) -> Option<String> {
    let mut lines = body.lines().skip_while(|line| {
        let name = line.strip_prefix("### ").and_then(|title| title.rsplit([':', '.', ' ']).next());
        name.is_none_or(|name| name.trim_end_matches("()") != member)
    });
    let mut out = vec![lines.next()?];
    let mut code = false;
    for line in lines {
        code ^= line.trim_start().starts_with("```");
        if !code && (line.starts_with("## ") || line.starts_with("### ")) {
            break;
        }
        out.push(line);
    }
    Some(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_read_by_section() {
        let engine = "# Engine\n- [No](/docs/no.md)\n## Ephemeral Methods\n- [`X:Y`](/docs/reference/engine/classes/X.md): z\n\
            ## Classes (2)\n- [Part](/docs/reference/engine/classes/Part.md): A `Class.BasePart|brick` with a `Enum.PartType`.\n\
            - [Evil](https://evil.example/x.md): no\n- broken\n## Enums (1)\n- [Font](/docs/reference/engine/enums/Font.md)\n";
        let found = read_list(engine, &engine_kind);
        assert_eq!(found.iter().map(|e| (e.title.as_str(), e.kind.as_str())).collect::<Vec<_>>(), [("Part", "Class"), ("Font", "Enum")]);
        assert_eq!(found[0].about, "A brick with a Enum.PartType.");
        assert_eq!(found[0].url(), "https://create.roblox.com/docs/reference/engine/classes/Part");
        let guides = read_list("## For Code Agents: Start Here\n- [a](/docs/a.md)\n## Parts\n- [Parts](/docs/en-us/parts.md)\n", &guide_kind);
        assert_eq!((guides.len(), guides[0].path.as_str(), guides[0].kind.as_str()), (1, "/docs/parts", "Parts"));
    }

    #[test]
    fn only_pages_of_the_site_are_kept() {
        assert_eq!(page_path("https://create.roblox.com/docs/en-us/a/B.md#Create").as_deref(), Some("/docs/a/B#Create"));
        for bad in ["https://devforum.roblox.com/t/x", "/docs/../admin", "/docs/", "/other/x.md", "/docs/a b", "/docs/a?x"] {
            assert_eq!(page_path(bad), None, "{bad}");
        }
    }

    fn entry(title: &str, kind: &str, about: &str) -> Entry {
        Entry { title: title.into(), path: format!("/docs/{title}"), kind: kind.into(), about: about.into() }
    }

    #[test]
    fn results_are_ranked_and_joined() {
        let pages = [entry("Parts", "Guide", ""), entry("PartOperation", "Class", ""), entry("Part", "Class", ""), entry("Seat", "Class", "A part")];
        let site = [entry("Part.Shape", "Member", ""), entry("Part", "Class", ""), entry("Bricks", "Guide", "")];
        let names = |query: &str| matches(&pages, &site, query).into_iter().map(|e| e.title).collect::<Vec<_>>();
        assert_eq!(names("part"), ["Part", "PartOperation", "Part.Shape", "Parts", "Seat", "Bricks"]);
        assert!(matches(&pages, &[], "привет 🙂").is_empty() && matches(&pages, &[], &"x".repeat(5000)).is_empty());
    }

    #[test]
    fn pages_lose_their_header_and_members_stand_alone() {
        let page = "---\nname: T\n---\n\n# Class: T\n\nSee [Tween](/docs/reference/Tween.md#Play).\n\n### Method: T:Create\n\nMakes one.\n```lua\n### no\n```\n\n### Method: T:Stop\n\nEnds.\n";
        let whole = readable_page(page, "");
        assert!(whole.starts_with("# Class: T") && whole.contains("](https://create.roblox.com/docs/reference/Tween#Play)"));
        assert_eq!(readable_page(page, "Create"), "### Method: T:Create\n\nMakes one.\n```lua\n### no\n```");
        assert!(readable_page(page, "Missing").starts_with("# Class: T"));
        assert_eq!(readable_page("", ""), "");
    }
}
