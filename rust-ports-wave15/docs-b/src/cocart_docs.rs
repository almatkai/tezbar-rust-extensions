//! CoCart Docs: guides, endpoints, hooks, error codes and recent pages, also in the menu bar or tray.
mod source;

use crate::shared::{self, Fact, Stored};
use serde_json::{json, Value};
use source::{HOOKS, SITE};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tokio::sync::Mutex;

const HOUR: i64 = 60 * 60;
const PAGE: usize = 50;
const RECENT: usize = 20;
/// Command name, tray resource and background lease key.
const MENU: &str = "menu-bar";

/// The order in which categories are listed.
const ORDER: [&str; 28] = [
    "Getting Started", "JWT Setup", "Overview", "Documentation", "Tutorials", "Knowledge Base", "Troubleshooting", "Cart", "Cart (Plus)", "Products", "Sessions", "Store",
    "User", "JWT", "Plugins", "API Reference", "Error Codes", "Developers", "JWT Developers", "Action Hooks", "Filters", "Functions", "JWT Action Hooks", "JWT Filters",
    "CLI Reference", "Breaking Changes", "Updates", "Resources",
];

const LINKS: [(&str, &str, &str, &str); 10] = [
    ("Documentation", "Documentation Home", "https://docs.cocartapi.com", "House"),
    ("Documentation", "Getting Started", "https://docs.cocartapi.com/getting-started", "Rocket"),
    ("Documentation", "API v2 Reference", "https://docs.cocartapi.com/api-reference/v2", "Code"),
    ("Documentation", "API v1 Reference (legacy)", "https://docs.cocartapi.com/api-reference/v1", "Code"),
    ("Documentation", "CLI Reference", "https://docs.cocartapi.com/cli-reference", "Terminal"),
    ("Documentation", "Breaking Changes", "https://docs.cocartapi.com/breaking-changes", "Warning"),
    ("Elsewhere", "CoCart Website", "https://cocartapi.com", "Globe"),
    ("Elsewhere", "GitHub", "https://github.com/cocart-headless", "Code"),
    ("Elsewhere", "Community", "https://cocartapi.com/community", "TwoPeople"),
    ("Elsewhere", "WordPress Plugin", "https://wordpress.org/plugins/cart-rest-api-for-woocommerce/", "Plug"),
];

async fn docs(ctx: &ExtensionContext, force: bool) -> Result<Stored, String> {
    shared::cached(ctx, "docs", HOUR, force, source::load()).await
}

async fn recents(ctx: &ExtensionContext) -> Vec<Value> {
    let store = sdk::read_store(ctx, "recent").await.unwrap_or_default();
    shared::list(&store["items"]).to_vec()
}

async fn remember(ctx: &ExtensionContext, item: &Value) {
    let entry = json!({
        "id": item["id"], "title": item["title"], "url": item["url"], "group": item["group"], "source": item["source"], "at": shared::now(),
    });
    let change = move |store: &mut Value| {
        let mut items = vec![entry];
        let old = shared::list(&store["items"]).iter().filter(|old| old["url"] != items[0]["url"]).take(RECENT - 1).cloned();
        let old: Vec<Value> = old.collect();
        items.extend(old);
        *store = json!({"items": items});
        Ok(())
    };
    // The list of recent pages is only a convenience.
    let _ = sdk::update_store(ctx, "recent", change).await;
}

/// Pages offered before anything was opened.
fn quick_access(docs: &Value) -> Vec<&Value> {
    let wanted = ["Getting Started", "Cart", "Products", "Sessions"];
    // A few of each, so that no group takes all places.
    let some = |group: &str| shared::list(docs).iter().filter(|doc| doc["version"] != "v1" && doc["group"] == *group).take(3).collect::<Vec<_>>();
    wanted.into_iter().flat_map(some).take(10).collect()
}

fn rank(group: &str) -> usize {
    ORDER.iter().position(|known| *known == group).unwrap_or(ORDER.len())
}

struct Screen {
    title: &'static str,
    placeholder: &'static str,
    /// Which list of the loaded docs is shown.
    list: &'static str,
    filter: &'static str,
}

fn screen(command: &str) -> Option<Screen> {
    let (title, placeholder, list, filter) = match command {
        "search-docs" => ("CoCart Docs", "Search the CoCart docs", "docs", "stable"),
        "browse-endpoints" => ("CoCart API Reference", "Search endpoints", "docs", "v2"),
        "search-hooks-filters" => ("CoCart Hooks & Filters", "Search hooks, filters and functions", "hooks", "all"),
        "search-error-codes" => ("CoCart Error Codes", "Search by code, status or message", "errors", "all"),
        "whats-new" => ("What's New in CoCart", "Search updates", "docs", "all"),
        _ => return None,
    };
    Some(Screen { title, placeholder, list, filter })
}

/// Whether an item belongs to the command at all.
fn offered(command: &str, item: &Value) -> bool {
    match command {
        "browse-endpoints" => item["source"] == "endpoints",
        "whats-new" => ["Updates", "Breaking Changes"].contains(&ui::text(item, "group")),
        _ => true,
    }
}

fn passes(command: &str, item: &Value, filter: &str) -> bool {
    let (group, version) = (ui::text(item, "group"), ui::text(item, "version"));
    match (command, filter) {
        (_, "all") => true,
        ("search-docs", "stable") => !["v1", "pre-release"].contains(&version),
        ("search-docs", "legacy") => version == "v1",
        ("search-docs", _) => filter.split_once(':').is_some_and(|(v, g)| v == version && g == group),
        ("browse-endpoints", _) => if filter == "v1" { version == "v1" } else { version != "v1" },
        _ => group == filter,
    }
}

fn options(command: &str, items: &[&Value]) -> Vec<(String, String)> {
    let same = |text: &str| (text.to_owned(), text.to_owned());
    let named = |list: &[(&str, &str)]| list.iter().map(|(id, title)| (id.to_string(), title.to_string())).collect::<Vec<_>>();
    match command {
        "search-docs" => {
            let mut options = named(&[("stable", "Current Docs"), ("legacy", "Legacy Docs (v1)"), ("all", "All Docs")]);
            let mut seen: BTreeMap<(usize, usize), (String, String)> = BTreeMap::new();
            for item in items {
                let (group, version) = (ui::text(item, "group"), ui::text(item, "version"));
                let place = ["v2", "shared", "v1", "pre-release"].iter().position(|v| *v == version).unwrap_or(4);
                let title = if version == "shared" { group.to_owned() } else { format!("{group} ({version})") };
                seen.entry((place, rank(group))).or_insert((format!("{version}:{group}"), title));
            }
            options.extend(seen.into_values());
            options
        }
        "browse-endpoints" => named(&[("v2", "API v2"), ("v1", "API v1 (legacy)"), ("all", "All Versions")]),
        "search-hooks-filters" => [("all".to_owned(), "All Types".to_owned())].into_iter().chain(HOOKS.iter().map(|name| same(name))).collect(),
        "search-error-codes" => {
            let statuses: std::collections::BTreeSet<&str> = items.iter().map(|item| ui::text(item, "group")).collect();
            [("all".to_owned(), "All Statuses".to_owned())].into_iter().chain(statuses.into_iter().map(same)).collect()
        }
        _ => named(&[("all", "Everything"), ("Updates", "Updates"), ("Breaking Changes", "Breaking Changes")]),
    }
}

/// How well an item fits, best first. Every word has to appear somewhere.
fn fit(item: &Value, query: &str) -> Option<u8> {
    let words: Vec<&str> = query.split_whitespace().collect();
    let title = ui::text(item, "title").to_lowercase();
    if words.iter().all(|word| title.contains(word)) {
        return Some(u8::from(!title.starts_with(query)));
    }
    let near = format!("{title} {} {} {}", ui::text(item, "desc"), ui::text(item, "url"), ui::text(item, "group")).to_lowercase();
    if words.iter().all(|word| near.contains(word)) {
        return Some(2);
    }
    let text = ui::text(item, "text").to_lowercase();
    words.iter().all(|word| near.contains(word) || text.contains(word)).then_some(3)
}

fn actions(view: &mut View, item: &Value, listed: bool) -> Vec<String> {
    let brief = json!({"id": item["id"], "title": item["title"], "url": item["url"], "group": item["group"], "source": item["source"]});
    let mut ids = vec![];
    let title = ui::text(item, "title");
    match ui::text(item, "source") {
        "hooks" => {
            if let Some(code) = item["code"].as_str() {
                ids.push(shared::copy(view, "Copy Example Code", code, "Code copied"));
            }
            ids.push(shared::copy(view, "Copy Name", title, "Name copied"));
        }
        "errors" => {
            ids.push(shared::copy(view, "Copy Error Code", title, "Error code copied"));
            ids.push(shared::copy(view, "Copy Message", ui::text(item, "desc"), "Message copied"));
        }
        _ => {}
    }
    ids.push(view.action("Open in Browser", "visit", brief.clone()));
    if listed && item["source"] != "errors" {
        ids.push(view.action("Read Here", "read", brief));
    }
    if let Some(path) = item["endpoint"].as_str() {
        ids.push(shared::copy(view, "Copy Endpoint Path", path, "Path copied"));
    }
    ids.push(shared::copy(view, "Copy URL", ui::text(item, "url"), "URL copied"));
    if !["hooks", "errors"].contains(&ui::text(item, "source")) {
        ids.push(shared::copy(view, "Copy Title", title, "Title copied"));
    }
    ids
}

fn icon(item: &Value) -> &'static str {
    match ui::text(item, "source") {
        "hooks" => "Plug",
        "errors" => "Warning",
        "endpoints" => "Code",
        _ => "Document",
    }
}

fn facts(item: &Value) -> Vec<Fact> {
    let url = ui::text(item, "url").to_owned();
    vec![
        Fact::Label("Category", ui::text(item, "group").to_owned()),
        Fact::Label("Version", Some(ui::text(item, "version")).filter(|v| *v != "shared").unwrap_or_default().to_owned()),
        Fact::Label("Endpoint", ui::text(item, "endpoint").to_owned()),
        Fact::Link("Page", url.trim_start_matches("https://").to_owned(), url),
    ]
}

fn page(item: &Value, max: usize) -> String {
    let title = ui::text(item, "title");
    let heading = if ["hooks", "errors"].contains(&ui::text(item, "source")) { shared::code(title) } else { ui::escape_markdown(title) };
    format!("# {heading}\n\n{}", shared::excerpt(ui::text(item, "text"), max))
}

fn list(command: &str, screen: &Screen, state: &mut Value, stored: &Stored) -> Value {
    let query = ui::text(state, "query").to_owned();
    let items: Vec<&Value> = shared::list(&stored.value[screen.list]).iter().filter(|item| offered(command, item)).collect();
    let options = options(command, &items);
    let mut filter = ui::text(state, "filter").to_owned();
    if !options.iter().any(|(id, _)| *id == filter) {
        filter = screen.filter.to_owned();
    }
    let needle = query.to_lowercase();
    let mut found: Vec<(u8, usize, &Value)> = items
        .into_iter()
        // A search looks through all pages, whatever is chosen.
        .filter(|item| (command == "search-docs" && !needle.is_empty()) || passes(command, item, &filter))
        .filter_map(|item| Some((fit(item, &needle)?, rank(ui::text(item, "group")), item)))
        .collect();
    if needle.is_empty() {
        found.sort_by_key(|(_, place, item)| (*place, item["status"].as_u64()));
    } else {
        found.sort_by_key(|(fit, _, _)| *fit);
    }
    let shown = PAGE * state["pages"].as_u64().unwrap_or(1).clamp(1, 20) as usize;
    let mut view = View::default();
    let refresh = view.action("Refresh Docs", "refresh", Value::Null);
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for (_, _, item) in found.iter().take(shown) {
        let mut ids = actions(&mut view, item, true);
        ids.push(refresh.clone());
        let mut row = shared::row(ui::text(item, "id"), ui::text(item, "title"), "", icon(item), ids);
        if let Some(tag) = item["tag"].as_str() {
            row["props"]["accessories"] = json!([{"tag": tag}]);
        }
        row["children"] = json!([shared::item_detail(&page(item, 3000), facts(item))]);
        let group = if !needle.is_empty() && screen.list != "errors" { "Results" } else { ui::text(item, "group") };
        match sections.iter_mut().find(|(known, _)| known == group) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((group.to_owned(), vec![row])),
        }
    }
    let children = if sections.is_empty() {
        vec![ui::empty("List.EmptyView", "Nothing found", "Try another word or another filter.", std::slice::from_ref(&refresh))]
    } else {
        sections.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect()
    };
    let picker = view.dropdown("Filter", &filter, "filter", options.iter().map(|(id, title)| (id.as_str(), title.as_str())));
    let props = json!({
        "__hasServerSearch": true, "filtering": false, "searchText": query, "searchBarPlaceholder": screen.placeholder, "searchBarAccessory": picker,
        "isShowingDetail": !found.is_empty(), "actionIds": [refresh], "pagination": {"hasMore": found.len() > shown, "pageSize": PAGE},
    });
    shared::finish(view, state, screen.title, ui::node("List", props, children))
}

fn reader(state: &mut Value, item: &Value) -> Value {
    let mut view = View::default();
    let mut ids = actions(&mut view, item, false);
    ids.push(view.action("Back", "back", Value::Null));
    let mut root = shared::detail(&page(item, 120_000), facts(item), &ids);
    root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    shared::finish(view, state, ui::text(item, "title"), root)
}

/// The page that `state.reading` names, in whichever list it is.
fn reading<'a>(state: &Value, all: &'a Value) -> Option<&'a Value> {
    let id = state["reading"].as_str()?;
    ["docs", "hooks", "errors"].iter().flat_map(|name| shared::list(&all[*name])).find(|item| item["id"] == id)
}

fn ago(seconds: i64) -> String {
    let count = |n: i64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match seconds {
        ..60 => "just now".into(),
        60..3600 => count(seconds / 60, "minute"),
        3600..86_400 => count(seconds / 3600, "hour"),
        _ => count(seconds / 86_400, "day"),
    }
}

fn recent_list(state: &mut Value, recent: &[Value], quick: &[&Value], warning: Option<&str>) -> Value {
    let filters = [("all", "All Pages"), ("docs", "Guides"), ("endpoints", "Endpoints"), ("hooks", "Hooks & Filters"), ("errors", "Error Codes")];
    let filter = filters.iter().map(|(id, _)| *id).find(|id| state["filter"] == *id).unwrap_or("all");
    let mut view = View::default();
    let refresh = view.action("Refresh Docs", "refresh", Value::Null);
    let mut rows = vec![];
    for item in recent.iter().filter(|item| filter == "all" || item["source"] == filter) {
        let mut ids = actions(&mut view, item, true);
        ids.push(view.action("Clear Recent Pages", "clear", Value::Null));
        let mut row = shared::row(&format!("recent-{}", ui::text(item, "id")), ui::text(item, "title"), ui::text(item, "group"), icon(item), ids);
        row["props"]["accessories"] = json!([{"text": ago(shared::now() - item["at"].as_i64().unwrap_or_default())}]);
        rows.push(row);
    }
    let mut children = if rows.is_empty() { vec![] } else { vec![ui::section("Recently Opened", rows)] };
    if filter == "all" && !quick.is_empty() {
        let mut rows = vec![];
        for item in quick {
            let mut ids = actions(&mut view, item, true);
            ids.push(refresh.clone());
            rows.push(shared::row(&format!("quick-{}", ui::text(item, "id")), ui::text(item, "title"), ui::text(item, "group"), icon(item), ids));
        }
        children.push(ui::section("Quick Access", rows));
    }
    if children.is_empty() {
        let text = warning.unwrap_or("Pages you open or read from the CoCart commands are listed here.");
        children.push(ui::empty("List.EmptyView", "No recent pages", text, std::slice::from_ref(&refresh)));
    }
    let picker = view.dropdown("Type", filter, "filter", filters.into_iter());
    let props = json!({"filtering": true, "searchBarPlaceholder": "Filter recent pages", "searchBarAccessory": picker, "actionIds": [refresh]});
    shared::finish(view, state, "Recent CoCart Docs", ui::node("List", props, children))
}

fn quick_links(state: &mut Value) -> Value {
    let mut view = View::default();
    let mut section = |name: &str| {
        let rows = LINKS.iter().filter(|(group, ..)| *group == name).map(|(_, title, url, icon)| {
            let ids = vec![view.action("Open in Browser", "open", *url), shared::copy(&mut view, "Copy URL", url, "URL copied")];
            shared::row(url, title, url.trim_start_matches("https://"), icon, ids)
        });
        ui::section(name, rows.collect())
    };
    let children = vec![section("Documentation"), section("Elsewhere")];
    shared::finish(view, state, "CoCart Quick Links", ui::node("List", json!({"filtering": true, "searchBarPlaceholder": "Filter links"}), children))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == MENU {
        if op != shared::RUN {
            return Ok(sdk::unchanged());
        }
        TRAY.lock().await.activate(ctx).await?;
        return Ok(sdk::no_view(if cfg!(target_os = "macos") { "CoCart Docs is in the menu bar" } else { "CoCart Docs is in the system tray" }));
    }
    let mut force = false;
    match op {
        shared::SEARCH => {
            state["query"] = json!(shared::typed(payload));
            state["pages"] = json!(1);
        }
        shared::MORE => state["pages"] = json!(state["pages"].as_u64().unwrap_or(1).saturating_add(1)),
        shared::ACTION => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = shared::common(ctx, &verb, &data).await {
                    return done;
                }
                match verb.as_str() {
                    "visit" => {
                        ui::open_url(ctx, ui::text(&data, "url")).await?;
                        remember(ctx, &data).await;
                        if command != "recent-docs" {
                            return Ok(sdk::unchanged());
                        }
                    }
                    "read" => {
                        remember(ctx, &data).await;
                        state["reading"] = data["id"].clone();
                    }
                    "back" => state["reading"] = Value::Null,
                    "clear" => {
                        let empty = |store: &mut Value| {
                            *store = json!({"items": []});
                            Ok(())
                        };
                        sdk::update_store(ctx, "recent", empty).await?;
                    }
                    "filter" => {
                        state["filter"] = json!(shared::picked(payload));
                        state["pages"] = json!(1);
                    }
                    _ => force = true,
                }
            }
        }
        _ => {}
    }
    if command == "quick-links" {
        return Ok(quick_links(state));
    }
    let loaded = docs(ctx, force).await;
    if let Some(item) = loaded.as_ref().ok().and_then(|stored| reading(state, &stored.value)) {
        return Ok(reader(state, item));
    }
    let reply = if command == "recent-docs" {
        let recent = recents(ctx).await;
        match &loaded {
            Ok(stored) => recent_list(state, &recent, &quick_access(&stored.value["docs"]), None),
            // Recent pages open without the docs.
            Err(reason) => recent_list(state, &recent, &[], Some(reason)),
        }
    } else {
        let screen = screen(command).ok_or("Unknown command")?;
        match &loaded {
            Ok(stored) => list(command, &screen, state, stored),
            Err(reason) => return Ok(shared::failure(state, "The CoCart docs could not be loaded", reason, false)),
        }
    };
    let warning = match &loaded {
        Ok(stored) => stored.warning.as_ref().map(|reason| format!("Showing saved docs. {reason}")),
        Err(reason) => Some(reason.clone()),
    };
    Ok(match warning {
        Some(text) => shared::with_notice(reply, &text, false),
        None => reply,
    })
}

// ---- Menu bar or tray ---------------------------------------------------------------------------

struct Menu {
    /// Menu item id to page.
    pages: BTreeMap<String, Value>,
}

static TRAY: Mutex<Menu> = Mutex::const_new(Menu { pages: BTreeMap::new() });

impl Menu {
    async fn show(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let recent = recents(ctx).await;
        let stored = docs(ctx, false).await.ok();
        let quick = stored.as_ref().map(|stored| quick_access(&stored.value["docs"])).unwrap_or_default();
        let mut pages = BTreeMap::new();
        let mut items = vec![];
        for (id, title, found) in [("recent", "Recently Opened", recent.iter().take(10).collect()), ("quick", "Quick Access", quick)] {
            if !found.is_empty() {
                items.push(json!({"id": id, "title": title, "enabled": false}));
            }
            for (n, item) in found.into_iter().enumerate() {
                let id = format!("{id}-{n}");
                let tag = item["tag"].as_str().map(|tag| format!("{tag} ")).unwrap_or_default();
                items.push(json!({"id": id, "title": ui::clean_line(&format!("{tag}{}", ui::text(item, "title")), 80)}));
                pages.insert(id, json!({"id": item["id"], "title": item["title"], "url": item["url"], "group": item["group"], "source": item["source"]}));
            }
        }
        for (id, title) in [("site", "Open Documentation"), ("github", "Open GitHub"), ("reload", "Refresh"), ("remove", "Remove CoCart Docs")] {
            items.push(json!({"id": id, "title": title}));
        }
        let request = json!({"resourceId": MENU, "title": "", "tooltip": "CoCart Docs", "icon": "resources/icon.png", "items": items});
        ui::checked(ctx.host("host.tray.set", request).await?, "Tezbar could not show the menu")?;
        self.pages = pages;
        Ok(())
    }

    /// Shows the menu and keeps the extension running for it, also after a restart.
    async fn activate(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        self.show(ctx).await?;
        let lease = ctx.host("host.background.retain", json!({"key": MENU, "durable": true, "data": {}})).await;
        if lease.is_ok_and(|reply| reply["retained"] == true && reply["key"] == MENU) {
            return Ok(());
        }
        // Without the lease nothing would answer a click: show nothing instead.
        let _ = ctx.host("host.tray.remove", json!({"resourceId": MENU})).await;
        Err("Tezbar could not keep the menu running. Try again.".into())
    }

    /// Gives the lease back first. If that fails the menu stays, so it can be tried again.
    async fn remove(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let reply = ctx.host("host.background.release", json!({"key": MENU})).await?;
        if reply["retained"] != false {
            return Err("Tezbar could not stop the menu. Try again.".into());
        }
        ui::checked(ctx.host("host.tray.remove", json!({"resourceId": MENU})).await?, "Tezbar could not remove the menu. Try again.")?;
        Ok(())
    }
}

/// Tezbar restarted and hands back the durable lease.
pub async fn background_activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != MENU {
        return Err("Unknown background key".into());
    }
    TRAY.lock().await.activate(ctx).await?;
    Ok(json!(true))
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != MENU {
        return Err("Unknown tray resource".into());
    }
    let mut menu = TRAY.lock().await;
    match ui::text(params, "actionId") {
        "remove" => menu.remove(ctx).await?,
        "reload" => {
            docs(ctx, true).await?;
            menu.show(ctx).await?;
        }
        "site" => drop(ui::open_url(ctx, SITE).await?),
        "github" => drop(ui::open_url(ctx, "https://github.com/cocart-headless/cocart").await?),
        id => {
            let page = menu.pages.get(id).cloned().ok_or("That page is no longer in the menu")?;
            ui::open_url(ctx, ui::text(&page, "url")).await?;
            remember(ctx, &page).await;
            // The page moves to the top of the recent ones.
            menu.show(ctx).await?;
        }
    }
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_choose_pages() {
        let doc = |group: &str, version: &str| json!({"group": group, "version": version, "source": "docs"});
        assert!(passes("search-docs", &doc("Cart", "v2"), "stable") && !passes("search-docs", &doc("Cart", "v1"), "stable"));
        assert!(passes("search-docs", &doc("Cart", "v1"), "legacy") && passes("search-docs", &doc("Cart", "v2"), "v2:Cart"));
        assert!(!passes("search-docs", &doc("Cart", "v1"), "v2:Cart") && passes("browse-endpoints", &doc("JWT", "shared"), "v2"));
        assert!(passes("search-error-codes", &doc("HTTP 404", ""), "HTTP 404") && !passes("whats-new", &doc("Updates", ""), "Breaking Changes"));
    }

    #[test]
    fn titles_fit_better_than_text() {
        let item = json!({"title": "Get Cart 😀", "desc": "Корзина", "text": "deep words", "url": "https://docs.cocartapi.com/x", "group": "Cart"});
        let fits = ["get", "cart", "корзина", "deep cart", "nothing", ""].map(|query| fit(&item, query));
        assert_eq!(fits, [Some(0), Some(1), Some(2), Some(3), None, Some(0)]);
    }

    #[test]
    fn times_are_short() {
        assert_eq!([-5, 59, 60, 7300, 90_000].map(ago), ["just now", "just now", "1 minute ago", "2 hours ago", "1 day ago"]);
    }
}
