//! Search Documentation: Craft docs, knowledge base and glossary, with bookmarks.
use crate::shared::{self, Fact};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};
use url::Url;

const SITE: &str = "https://craftcms.com";
const DAY: i64 = 24 * 60 * 60;
const RECENT: usize = 10;
/// Searches kept on disk.
const SEARCHES: usize = 25;

const SECTIONS: [(&str, &str); 7] = [
    ("all", "All Docs"),
    ("cms", "Craft CMS"),
    ("commerce", "Craft Commerce"),
    ("cloud", "Craft Cloud"),
    ("knowledge-base", "Knowledge Base"),
    ("glossary", "Glossary"),
    ("bookmarks", "Bookmarks"),
];

struct Settings {
    cms: String,
    commerce: String,
    compact: bool,
}

impl Settings {
    fn read(payload: &Value) -> Self {
        let version = |name: &str| {
            let value = ui::text(&payload["preferences"], name);
            let known = value.strip_suffix(".x").is_some_and(|n| !n.is_empty() && n.len() < 3 && n.bytes().all(|b| b.is_ascii_digit()));
            if known { value.to_owned() } else { "5.x".to_owned() }
        };
        Self { cms: version("cmsVersion"), commerce: version("commerceVersion"), compact: payload["preferences"]["viewMode"] == "compact" }
    }

    fn version(&self, product: &str) -> Option<&str> {
        match product {
            "cms" => Some(&self.cms),
            "commerce" => Some(&self.commerce),
            _ => None,
        }
    }

    fn title(&self, section: &str) -> String {
        let name = SECTIONS.iter().find(|(id, _)| *id == section).map_or("All Docs", |(_, name)| name);
        self.version(section).map_or(name.to_owned(), |version| format!("{name} {version}"))
    }
}

/// The part of the site and the docs version that an address belongs to.
fn place(url: &str) -> (&'static str, Option<&str>) {
    let path = url.strip_prefix(SITE).unwrap_or(url).trim_start_matches('/');
    let mut parts = path.split('/');
    let version = |part: Option<&'_ str>| part.is_some_and(|p| p.strip_suffix(".x").is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())));
    match (parts.next(), parts.next()) {
        (Some("knowledge-base"), _) => ("knowledge-base", None),
        (Some("glossary"), _) => ("glossary", None),
        (Some("cloud"), _) | (Some("docs"), Some("cloud")) => ("cloud", None),
        (Some("docs"), Some("commerce")) => ("commerce", parts.next().filter(|p| version(Some(p)))),
        (Some("docs"), first) => ("cms", first.filter(|p| version(Some(p)))),
        _ => ("other", None),
    }
}

/// Whether a result belongs in the section. Pages without a version fit every version.
fn belongs(item: &Value, section: &str, settings: &Settings) -> bool {
    let (product, version) = place(ui::text(item, "url"));
    (section == "all" || section == product) && version.is_none_or(|v| settings.version(product).is_none_or(|wanted| wanted == v))
}

fn absolute(base: &str, href: &str) -> Option<String> {
    let url = Url::parse(base).ok()?.join(href).ok()?;
    let link = tezbar_port_kit::web::safe_link(url.as_str())?;
    // Links inside the docs name the source file.
    Some(link.replacen(".md", "", usize::from(link.starts_with(SITE))))
}

/// Slugs of glossary terms that the text links to.
fn terms(html: &str, own: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for rest in html.split("/glossary/").skip(1) {
        let slug: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').take(80).collect();
        if !slug.is_empty() && slug != own && !found.contains(&slug) {
            found.push(slug);
        }
    }
    found.truncate(12);
    found
}

/// One search result or glossary term, reduced to what is shown.
fn item(raw: &Value) -> Option<Value> {
    let url = absolute(SITE, Some(ui::text(raw, "url")).filter(|url| !url.is_empty())?)?;
    let (html, slug) = (ui::bounded(ui::text(raw, "summaryHtml"), 20_000), ui::clean_line(ui::text(raw, "slug"), 100));
    let mut related = terms(&html, &slug);
    let mut links = vec![];
    for link in shared::list(&raw["docsLinks"]) {
        let Some(target) = absolute(SITE, ui::text(link, "url")) else { continue };
        if place(&target).0 == "glossary" {
            related.extend(terms(&target, &slug).into_iter().filter(|slug| !related.contains(slug)).collect::<Vec<_>>());
        } else if links.len() < 6 {
            links.push(json!({"title": ui::clean_line(ui::text(link, "title"), 120), "url": target}));
        }
    }
    let summary = shared::html_markdown(&html, |href| absolute(&url, href));
    let summary = if summary.is_empty() { ui::escape_markdown(ui::text(raw, "summaryPlain")) } else { summary };
    let title = ui::clean_line(&ui::text(raw, "title").replace('`', ""), 200);
    Some(json!({
        "title": if title.is_empty() { url.clone() } else { title },
        "url": url,
        "slug": slug,
        "type": ui::clean_line(ui::text(raw, "type"), 200),
        "plain": ui::clean_line(ui::text(raw, "summaryPlain"), 600),
        "summary": ui::bounded(&summary, 8000),
        "links": links,
        "terms": related,
    }))
}

fn items(raw: &Value) -> Result<Value, String> {
    let raw = raw.as_array().ok_or("Craft's website returned an unknown answer")?;
    Ok(json!(raw.iter().filter_map(item).take(400).collect::<Vec<_>>()))
}

async fn glossary(ctx: &ExtensionContext, force: bool) -> Result<shared::Stored, String> {
    let fetch = async { items(&Request::get(format!("{SITE}/api/glossary")).json().await?) };
    shared::cached(ctx, "glossary", DAY, force, fetch).await
}

fn search_url(query: &str, section: &str, settings: &Settings) -> Option<String> {
    let mut url = Url::parse(SITE).ok()?;
    url.set_path("/api/docs/search");
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("query", query);
        if let Some(version) = settings.version(section) {
            pairs.append_pair("product", section).append_pair("version", version.trim_end_matches(".x"));
        }
        match section {
            "cms" => pairs.append_pair("scopes[]", &format!("docs/{}", settings.cms)),
            "commerce" | "cloud" => pairs.append_pair("scopes[]", &format!("docs/{section}")),
            _ => &mut pairs,
        };
    }
    Some(url.into())
}

/// Results for one address, from disk while they are fresh or the website cannot be reached.
async fn search(ctx: &ExtensionContext, url: String, force: bool) -> Result<(Value, Option<String>), String> {
    let store = sdk::read_store(ctx, "searches").await.unwrap_or_default();
    let known = shared::list(&store["entries"]).iter().find(|entry| entry["url"] == url.as_str());
    let fresh = known.and_then(|entry| entry["at"].as_i64()).is_some_and(|at| (0..DAY).contains(&(shared::now() - at)));
    if let Some(entry) = known.filter(|_| fresh && !force) {
        return Ok((entry["items"].clone(), None));
    }
    let fetched = match Request::get(url.as_str()).json().await {
        Ok(raw) => items(&raw),
        Err(reason) => Err(reason),
    };
    match (fetched, known) {
        (Ok(found), _) => {
            let entry = json!({"url": url, "at": shared::now(), "items": found});
            let _ = sdk::update_store(ctx, "searches", move |store| {
                let mut entries = vec![entry];
                entries.extend(shared::list(&store["entries"]).iter().filter(|old| old["url"] != url.as_str()).take(SEARCHES - 1).cloned());
                *store = json!({"entries": entries});
                Ok(())
            })
            .await;
            Ok((found, None))
        }
        (Err(reason), Some(entry)) => Ok((entry["items"].clone(), Some(reason))),
        (Err(reason), None) => Err(reason),
    }
}

async fn saved(ctx: &ExtensionContext, name: &str) -> Vec<Value> {
    let store = sdk::read_store(ctx, name).await.unwrap_or_default();
    shared::list(&store["items"]).to_vec()
}

/// Puts an item at the top of a saved list, or takes it out.
async fn update(ctx: &ExtensionContext, name: &str, item: &Value, keep: bool, limit: usize) -> Result<(), String> {
    let item = item.clone();
    let change = move |store: &mut Value| {
        let mut items: Vec<Value> = shared::list(&store["items"]).iter().filter(|old| old["url"] != item["url"]).cloned().collect();
        if keep {
            items.insert(0, item);
        }
        items.truncate(limit);
        *store = json!({"items": items});
        Ok(())
    };
    sdk::update_store(ctx, name, change).await.map(|_| ())
}

fn page(item: &Value) -> String {
    format!("# {}\n\n{}\n", ui::escape_markdown(ui::text(item, "title")), ui::text(item, "summary"))
}

/// `resaving-elements` as `Resaving elements`.
fn label(slug: &str) -> String {
    let words = slug.replace('-', " ");
    let mut letters = words.chars();
    letters.next().map_or(String::new(), |first| first.to_uppercase().chain(letters).collect())
}

fn facts(item: &Value) -> Vec<Fact> {
    let url = ui::text(item, "url").to_owned();
    let mut facts = vec![
        Fact::Label("Section", ui::text(item, "type").to_owned()),
        Fact::Link("Page", url.trim_start_matches("https://").to_owned(), url),
    ];
    for link in shared::list(&item["links"]) {
        facts.push(Fact::Link("In the Docs", ui::text(link, "title").to_owned(), ui::text(link, "url").to_owned()));
    }
    facts.push(Fact::Tags("Related Terms", shared::list(&item["terms"]).iter().filter_map(Value::as_str).map(label).collect()));
    facts
}

/// The actions a page has in the list and on its own screen.
fn actions(view: &mut View, item: &Value, bookmarked: bool, listed: bool) -> Vec<String> {
    let mut ids = vec![view.action("Open in Browser", "visit", item.clone())];
    if listed {
        ids.push(view.action("View Details", "item", item.clone()));
    }
    let (title, verb) = if bookmarked { ("Remove Bookmark", "unmark") } else { ("Bookmark", "mark") };
    let mark = view.action(title, verb, item.clone());
    shared::shortcut(view, &mark, "b", false);
    ids.extend([mark, shared::copy(view, "Copy URL", ui::text(item, "url"), "URL copied")]);
    for link in shared::list(&item["links"]) {
        ids.push(view.action(&format!("Docs: {}", ui::text(link, "title")), "open", ui::text(link, "url")));
    }
    if !listed {
        for slug in shared::list(&item["terms"]).iter().filter_map(Value::as_str) {
            ids.push(view.action(&format!("Term: {}", label(slug)), "term", slug));
        }
    }
    ids
}

struct Screen<'a> {
    section: &'a str,
    settings: &'a Settings,
    bookmarks: Vec<Value>,
}

impl Screen<'_> {
    fn marked(&self, item: &Value) -> bool {
        self.bookmarks.iter().any(|known| known["url"] == item["url"])
    }

    fn row(&self, view: &mut View, item: &Value) -> Value {
        let marked = self.marked(item);
        let ids = actions(view, item, marked, true);
        let icon = match place(ui::text(item, "url")).0 {
            "glossary" => "Book",
            "knowledge-base" => "QuestionMark",
            "cloud" => "Cloud",
            "commerce" => "Cart",
            _ => "Document",
        };
        let subtitle = if self.settings.compact { ui::text(item, "type") } else { "" };
        let mut row = shared::row(ui::text(item, "url"), ui::text(item, "title"), subtitle, icon, ids);
        if marked && self.section != "bookmarks" {
            row["props"]["accessories"] = json!([{"text": "Bookmarked"}]);
        }
        if !self.settings.compact {
            row["children"] = json!([shared::item_detail(&page(item), facts(item))]);
        }
        row
    }

    /// Lists `items`, or explains why there are none.
    fn list(&self, state: &mut Value, items: &[Value], empty: (&str, &str)) -> Value {
        let query = ui::text(state, "query").to_owned();
        let mut view = View::default();
        let mut children = vec![];
        if items.is_empty() {
            children.push(ui::empty("List.EmptyView", empty.0, empty.1, &[]));
        } else if self.section == "glossary" && query.is_empty() {
            let mut letters: Vec<(char, Vec<Value>)> = vec![];
            for item in items {
                let first = ui::text(item, "title").chars().next().map(|c| c.to_ascii_uppercase()).filter(char::is_ascii_uppercase);
                let row = self.row(&mut view, item);
                let letter = first.unwrap_or('#');
                match letters.iter_mut().find(|(known, _)| *known == letter) {
                    Some((_, rows)) => rows.push(row),
                    None => letters.push((letter, vec![row])),
                }
            }
            letters.sort_by_key(|(letter, _)| (*letter == '#', *letter));
            children.extend(letters.into_iter().map(|(letter, rows)| ui::section(&letter.to_string(), rows)));
        } else {
            let rows = items.iter().map(|item| self.row(&mut view, item)).collect();
            let title = if self.section == "all" && query.is_empty() { "Recently Opened" } else { SECTIONS.iter().find(|(id, _)| *id == self.section).map_or("Results", |(_, name)| name) };
            children.push(ui::section(title, rows));
        }
        let options: Vec<(&str, String)> = SECTIONS.iter().map(|(id, _)| (*id, self.settings.title(id))).collect();
        let picker = view.dropdown("Section", self.section, "section", options.iter().map(|(id, title)| (*id, title.as_str())));
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let props = json!({
            "__hasServerSearch": true, "filtering": false, "searchText": query, "actionIds": [refresh],
            "isShowingDetail": !self.settings.compact && !items.is_empty(), "searchBarAccessory": picker,
            "searchBarPlaceholder": format!("Search {}", self.settings.title(self.section)),
        });
        shared::finish(view, state, "Craft CMS Documentation", ui::node("List", props, children))
    }
}

fn contains(item: &Value, query: &str) -> bool {
    let query = query.to_lowercase();
    ["title", "slug", "plain", "url"].iter().any(|key| ui::text(item, key).to_lowercase().contains(&query))
}

async fn render(ctx: &ExtensionContext, payload: &Value, state: &mut Value, force: bool) -> CoreResult {
    let settings = Settings::read(payload);
    let section = SECTIONS.iter().map(|(id, _)| *id).find(|id| state["section"] == *id).unwrap_or("all");
    let query = ui::text(state, "query").to_owned();
    let screen = Screen { section, settings: &settings, bookmarks: saved(ctx, "bookmarks").await };
    if let Some(item) = state["trail"].as_array().and_then(|trail| trail.last()).cloned() {
        let mut view = View::default();
        let mut ids = actions(&mut view, &item, screen.marked(&item), false);
        ids.push(view.action("Back", "back", Value::Null));
        let mut root = shared::detail(&page(&item), facts(&item), &ids);
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
        root["props"]["id"] = item["url"].clone();
        return Ok(shared::finish(view, state, ui::text(&item, "title"), root));
    }
    if section == "bookmarks" {
        let found: Vec<Value> = screen.bookmarks.iter().filter(|item| contains(item, &query)).cloned().collect();
        let empty = if query.is_empty() { ("No bookmarks", "Use the Bookmark action on a page to keep it here.") } else { ("No matching bookmarks", "Try another word.") };
        return Ok(screen.list(state, &found, empty));
    }
    let nothing = ("Nothing found", "Try another word, or choose All Docs.");
    let result = if section == "glossary" {
        glossary(ctx, force).await.map(|stored| {
            let found = shared::list(&stored.value).iter().filter(|item| contains(item, &query)).cloned().collect::<Vec<_>>();
            (found, stored.warning)
        })
    } else if query.is_empty() {
        let recent = if section == "all" { saved(ctx, "recent").await } else { vec![] };
        return Ok(screen.list(state, &recent, ("Search the Craft docs", "Type a word, or choose Glossary to browse all terms.")));
    } else {
        let url = search_url(&query, section, &settings).ok_or("That search is not possible")?;
        search(ctx, url, force).await.map(|(found, warning)| {
            let found = shared::list(&found).iter().filter(|item| belongs(item, section, &settings)).cloned().collect::<Vec<_>>();
            (found, warning)
        })
    };
    match result {
        Ok((found, warning)) => {
            let reply = screen.list(state, &found, nothing);
            Ok(match warning {
                Some(reason) => shared::with_notice(reply, &format!("Showing saved results. {reason}"), false),
                None => reply,
            })
        }
        Err(reason) => {
            // The search bar stays, so another search can be typed at once.
            let mut reply = shared::failure(state, "The Craft docs could not be loaded", &reason, false);
            reply["root"]["props"]["searchText"] = json!(query);
            reply["root"]["props"]["__hasServerSearch"] = json!(true);
            Ok(reply)
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut force = false;
    match op {
        shared::RUN => {
            let term = shared::argument(payload, "term");
            let choices = sdk::read_store(ctx, "choices").await.unwrap_or_default();
            // A typed term is searched everywhere, whatever was chosen last.
            state["section"] = if term.is_empty() { choices["section"].clone() } else { json!("all") };
            state["query"] = json!(term);
        }
        shared::SEARCH => {
            state["query"] = json!(shared::typed(payload));
            // The next key cancels this call before it reaches the website.
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        shared::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return render(ctx, payload, state, false).await };
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            match verb.as_str() {
                "visit" => {
                    ui::open_url(ctx, ui::text(&data, "url")).await?;
                    // The page is open; the list of recent pages is only a convenience.
                    let _ = update(ctx, "recent", &data, true, RECENT).await;
                    return Ok(sdk::unchanged());
                }
                "section" => {
                    let section = json!(shared::picked(payload));
                    state["section"] = section.clone();
                    let _ = sdk::update_store(ctx, "choices", move |store| {
                        store["section"] = section;
                        Ok(())
                    })
                    .await;
                }
                "mark" | "unmark" => {
                    update(ctx, "bookmarks", &data, verb == "mark", 500).await?;
                    let text = if verb == "mark" { "Bookmarked" } else { "Bookmark removed" };
                    return Ok(shared::with_notice(render(ctx, payload, state, false).await?, text, true));
                }
                "item" => state["trail"] = json!([data]),
                "term" => {
                    let stored = glossary(ctx, false).await?;
                    let term = shared::list(&stored.value).iter().find(|item| data == ui::text(item, "slug")).cloned();
                    let term = term.ok_or("That term is not in the glossary")?;
                    if let Some(trail) = state["trail"].as_array_mut() {
                        trail.push(term);
                        if trail.len() > 20 {
                            trail.remove(0);
                        }
                    }
                }
                "back" => {
                    if let Some(trail) = state["trail"].as_array_mut() {
                        trail.pop();
                    }
                }
                _ => force = true,
            }
        }
        _ => {}
    }
    render(ctx, payload, state, force).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings::read(&json!({"preferences": {"cmsVersion": "4.x", "commerceVersion": null, "viewMode": 5}}))
    }

    #[test]
    fn addresses_have_a_place() {
        for (url, expected) in [
            ("https://craftcms.com/docs/5.x/reference/entries", ("cms", Some("5.x"))),
            ("https://craftcms.com/docs/commerce/4.x/system", ("commerce", Some("4.x"))),
            ("https://craftcms.com/docs/getting-started-tutorial/configure", ("cms", None)),
            ("https://craftcms.com/docs/cloud/deploy", ("cloud", None)),
            ("https://craftcms.com/glossary/entry", ("glossary", None)),
            ("https://craftcms.com/knowledge-base/x", ("knowledge-base", None)),
            ("https://example.com/docs/5.x", ("other", None)),
        ] {
            assert_eq!(place(url), expected, "{url}");
        }
    }

    #[test]
    fn other_versions_are_left_out() {
        let shown = |url: &str, section: &str| belongs(&json!({"url": url}), section, &settings());
        assert!(shown("https://craftcms.com/docs/4.x/a", "all") && !shown("https://craftcms.com/docs/5.x/a", "all"));
        assert!(shown("https://craftcms.com/docs/commerce/5.x/a", "commerce") && !shown("https://craftcms.com/docs/4.x/a", "commerce"));
        assert!(shown("https://craftcms.com/glossary/a", "all") && shown("https://craftcms.com/docs/tutorial", "cms"));
    }

    #[test]
    fn searches_name_the_product() {
        assert_eq!(search_url("я & b", "all", &settings()).unwrap(), "https://craftcms.com/api/docs/search?query=%D1%8F+%26+b");
        assert_eq!(search_url("a", "cms", &settings()).unwrap(), "https://craftcms.com/api/docs/search?query=a&product=cms&version=4&scopes%5B%5D=docs%2F4.x");
        assert_eq!(search_url("a", "cloud", &settings()).unwrap(), "https://craftcms.com/api/docs/search?query=a&scopes%5B%5D=docs%2Fcloud");
    }

    #[test]
    fn a_result_is_reduced() {
        let raw = json!({
            "title": "`craft.entries` 😀", "url": "https://craftcms.com/docs/5.x/reference/field-types/entries", "slug": "entries", "type": "T",
            "summaryPlain": "Plain", "summaryHtml": "<p>See <a href=\"../element-types/entries.md\">entries</a> and <a href=\"/glossary/section\">sections</a></p>",
            "docsLinks": [{"title": "A", "url": "/docs/5.x/a"}, {"title": "B", "url": "https://craftcms.com/glossary/matrix"}, {"title": "C", "url": "javascript:x"}],
        });
        let item = item(&raw).unwrap();
        assert_eq!(item["title"], "craft.entries 😀");
        assert_eq!(item["summary"], "See [entries](https://craftcms.com/docs/5.x/reference/element-types/entries) and [sections](https://craftcms.com/glossary/section)");
        assert_eq!(item["links"], json!([{"title": "A", "url": "https://craftcms.com/docs/5.x/a"}]));
        assert_eq!(item["terms"], json!(["section", "matrix"]));
        assert_eq!(label("resaving-elements"), "Resaving elements");
        assert!(items(&json!({"error": 1})).is_err());
        assert_eq!(items(&json!([5, {"url": "javascript:alert(1)"}])).unwrap(), json!([]));
    }
}
