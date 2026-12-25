//! DocSearch: one command per documentation site, each asking the search index of that site.
mod sites;

use crate::kit::{self, Listing, Next, Page, Panel, Shelf};
use serde_json::{json, Value};
use sites::{Engine, Site};
use std::{collections::BTreeMap, sync::Mutex};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const STORE: &str = "docsearch";
/// What both services send when no number is given.
const HITS: usize = 20;
/// Stand-ins for the start and end of a highlighted word. They survive the escaping of the text.
const MARKS: (&str, &str) = ("\u{e000}", "\u{e001}");

static PAGES: Shelf<Vec<Page>> = Mutex::new(BTreeMap::new());

/// One result, whatever service it came from.
#[derive(Debug, PartialEq)]
struct Hit {
    title: String,
    address: String,
    /// Markdown, or nothing for a heading.
    content: String,
}

// ---------------------------------------------------------------- Results

fn joined<'a>(parts: impl Iterator<Item = &'a Value>) -> String {
    parts.filter_map(Value::as_str).filter(|part| !part.trim().is_empty()).collect::<Vec<_>>().join(" > ")
}

/// The path through the headings of a page, or the name of the entry.
fn title(hit: &Value) -> String {
    let own = ["title", "name"].into_iter().map(|key| ui::text(hit, key)).find(|text| !text.is_empty()).unwrap_or_default();
    let path = match &hit["hierarchy"] {
        Value::Object(levels) => joined(levels.values()),
        Value::Array(levels) => joined(levels.iter()),
        _ => joined((0..7).map(|level| &hit[format!("hierarchy_lvl{level}")])),
    };
    let entry = ["path", "slug", "name"].iter().any(|key| hit.get(key).is_some());
    let text = if (entry && !own.is_empty()) || path.is_empty() { own.to_owned() } else { path };
    ui::clean_line(&kit::decode_entities(&text), 300)
}

fn under(home: &str, path: &str) -> String {
    if path.starts_with("https://") || path.starts_with("http://") {
        return path.to_owned();
    }
    format!("{}/{}", home.trim_end_matches('/'), path.trim_start_matches('/'))
}

/// Indexes name the page of a hit in different ways.
fn address(hit: &Value, home: &str) -> Option<String> {
    let path = ui::text(hit, "docPath");
    if !path.is_empty() {
        let anchor = Some(ui::text(hit, "anchor")).filter(|anchor| !anchor.is_empty());
        return web::safe_link(&under(home, &anchor.map_or_else(|| path.to_owned(), |anchor| format!("{path}#{anchor}"))));
    }
    let known = ["path", "slug", "url", "objectID"].into_iter().map(|key| ui::text(hit, key)).find(|text| !text.is_empty())?;
    web::safe_link(&under(home, known))
}

fn content(hit: &Value) -> String {
    let marked = ["content", "text", "subtitle"].into_iter().map(|key| ui::text(&hit["_highlightResult"][key], "value"));
    let formatted = [ui::text(&hit["_formatted"], "content")].into_iter();
    let plain = ["content", "description"].into_iter().map(|key| ui::text(hit, key));
    let Some(text) = marked.chain(formatted).chain(plain).find(|text| !text.trim().is_empty()) else { return String::new() };
    let text = ui::escape_markdown(&kit::clip(&kit::decode_entities(text), 4000));
    text.replace(MARKS.0, "**").replace(MARKS.1, "**")
}

fn hits(answer: &Value, home: &str) -> Result<Vec<Hit>, String> {
    let found = answer["hits"].as_array().ok_or("The search service sent an answer this extension does not know")?;
    Ok(found
        .iter()
        .filter_map(|hit| Some(Hit { address: address(hit, home)?, title: title(hit), content: content(hit) }))
        .map(|mut hit| {
            if hit.title.is_empty() {
                hit.title = kit::clip(&hit.address, 200);
            }
            hit
        })
        .collect())
}

/// Pages of a published list, best matches first: all words in the title, then anywhere.
fn listed(pages: &[Page], search: &str) -> Vec<Hit> {
    let mut found: Vec<(u8, &Page)> = pages
        .iter()
        .filter_map(|page| {
            let anywhere = [&page.section, &page.title, &page.description, &page.address].map(String::as_str).join("\n");
            let rank = if kit::matches(search, &page.title) { 0 } else { 1 };
            kit::matches(search, &anywhere).then_some((rank, page))
        })
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    let hit = |page: &Page| Hit {
        title: if page.section.is_empty() { page.title.clone() } else { format!("{} > {}", page.section, page.title) },
        address: page.address.trim_end_matches(".md").to_owned(),
        content: ui::escape_markdown(&page.description),
    };
    found.into_iter().map(|(_, page)| hit(page)).collect()
}

// ---------------------------------------------------------------- Search

/// The parameters of a search together with those of the site.
fn body(site: &Site, own: Value) -> Value {
    let mut all = own;
    if let (Some(all), Ok(Value::Object(extra))) = (all.as_object_mut(), serde_json::from_str(site.extra)) {
        all.extend(extra);
    }
    all
}

async fn ask(ctx: &ExtensionContext, site: &Site, search: &str, again: bool) -> Result<(Vec<Hit>, Option<String>), String> {
    let request = match site.engine {
        Engine::Algolia(app) => {
            let own = json!({"query": search, "hitsPerPage": HITS, "highlightPreTag": MARKS.0, "highlightPostTag": MARKS.1});
            web::Request::post(format!("https://{}-dsn.algolia.net/1/indexes/{}/query", app.to_lowercase(), site.index), body(site, own))
                .header("X-Algolia-Application-Id", app)
                .header("X-Algolia-API-Key", site.key)
        }
        Engine::Meilisearch(host) => {
            let own = json!({
                "q": search, "limit": HITS, "attributesToHighlight": ["content"], "attributesToCrop": ["content"],
                "cropLength": 30, "highlightPreTag": MARKS.0, "highlightPostTag": MARKS.1,
            });
            web::Request::post(format!("{host}/indexes/{}/search", site.index), body(site, own)).bearer(site.key)
        }
        Engine::Pages(source) => {
            let (pages, note) = kit::load(ctx, &PAGES, source, again, kit::page_list).await?;
            return Ok((listed(&pages, search), note));
        }
    };
    let reply = request.send().await?;
    if matches!(reply.status, 401 | 403 | 404) {
        // The keys are built in, so the advice to check the settings would lead nowhere.
        return Err("This site has closed or replaced its search index. Its documentation is still open in the browser.".into());
    }
    Ok((hits(&reply.success()?.json()?, site.home)?, None))
}

async fn show(ctx: &ExtensionContext, command: &str, state: &mut Value, again: bool) -> CoreResult {
    let (name, sites) = sites::of(command).ok_or("Unknown command")?;
    let site = sites.iter().find(|site| site.tag == ui::text(state, "tag")).or(sites.first()).ok_or("Unknown command")?;
    let (found, trouble, note) = match ask(ctx, site, kit::search(state), again).await {
        Ok((found, note)) => (found, None, note),
        Err(reason) => (vec![], Some(reason), None),
    };
    let mut view = View::default();
    let home = view.act("Open Documentation", "open", site.home);
    let limit = kit::limit(state);
    let rows: Vec<Value> = found.iter().take(limit).enumerate().map(|(index, hit)| {
        let actions = kit::link_actions(&mut view, &hit.address);
        let icon = if hit.content.is_empty() { "raycast-hashtag" } else { "raycast-paragraph" };
        let mut row = kit::with_icon(ui::list_item(&format!("{index}"), &hit.title, "", None, actions), icon);
        let rule = if hit.content.is_empty() { "" } else { "\n\n---\n\n" };
        row["children"] = json!([kit::beside(&format!("### {}{rule}{}", ui::escape_markdown(&hit.title), hit.content), vec![])]);
        row
    }).collect();
    let listing = Listing {
        title: name,
        hint: "Search the documentation",
        dropdown: Some(kit::dropdown(&mut view, "Select Tag", site.tag, "tag", sites.iter().map(|site| (site.tag, site.tag)))),
        rows,
        empty: match &trouble {
            Some(reason) => ("The Search Failed", reason),
            None => ("Nothing Found", "Try other words, or another version or language."),
        },
        ways: vec![home],
        detail: found.iter().any(|hit| !hit.content.is_empty()),
        more: found.len() > limit,
    };
    let reply = kit::finish(view, state, listing);
    Ok(note.into_iter().fold(reply, |reply, note| kit::with_notice(reply, &note, false)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match kit::begin(ctx, op, payload, state).await {
        Next::Done(result) => result,
        Next::Draw(again) => {
            if op == "extension:run-command" {
                if kit::search(state).is_empty() {
                    state["search"] = json!(ui::text(&payload["argumentValues"], "search").trim());
                }
                // Without the saved choice the first version is shown.
                state["tag"] = sdk::read_store(ctx, STORE).await.unwrap_or_default()[command].clone();
            }
            show(ctx, command, state, again).await
        }
        Next::Act(..) => {
            let tag = ui::text(&payload["formValues"], "value").to_owned();
            state["tag"] = json!(tag);
            let command_name = command.to_owned();
            let saved = sdk::update_store(ctx, STORE, move |store| {
                if !store.is_object() {
                    *store = json!({});
                }
                store[command_name] = json!(tag);
                Ok(())
            });
            let saved = saved.await;
            let reply = show(ctx, command, state, false).await?;
            Ok(if saved.is_ok() { reply } else { kit::with_notice(reply, "This choice could not be saved for the next time", false) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMANDS: &str = include_str!("../docsearch/extension.json");

    #[test]
    fn every_command_has_valid_sites() {
        let manifest: Value = serde_json::from_str(COMMANDS).unwrap();
        let commands = manifest["commands"].as_array().unwrap();
        assert_eq!(commands.len(), 45);
        for command in commands {
            let (_, sites) = sites::of(command["name"].as_str().unwrap()).unwrap();
            for (index, site) in sites.iter().enumerate() {
                assert!(web::safe_link(site.home).is_some());
                assert!(site.extra.is_empty() || serde_json::from_str::<Value>(site.extra).unwrap().is_object(), "{}", site.extra);
                assert!(sites[..index].iter().all(|other| other.tag != site.tag));
            }
        }
        assert!(sites::of("nope").is_none());
    }

    #[test]
    fn hits_of_all_shapes_are_read() {
        let answer = json!({"hits": [
            {"url": "https://a.example/x#y", "hierarchy": {"lvl0": "Guide", "lvl1": "A &amp; B", "lvl2": null}, "content": null},
            {"url": "/guides/auth", "title": "Auth", "hierarchy": null, "description": "Sign *in*", "_highlightResult": {"content": {"value": ""}}},
            {"slug": "/docs/s", "title": "Session", "objectID": "7", "_highlightResult": {"subtitle": {"value": "\u{e000}Der\u{e001} <b>"}}},
            {"docPath": "/manual/p", "anchor": "top", "objectID": "/manual/p-1", "hierarchy": {"lvl0": "Basics"}},
            {"objectID": "oak", "name": "oak", "description": "Привет"},
            {"url": "/x", "hierarchy_lvl0": "Eins", "hierarchy_lvl1": null, "hierarchy_lvl2": "Zwei"},
            {"url": "javascript:alert(1)", "title": 5}, {}, null, 7,
        ]});
        let hits = hits(&answer, "https://home.example/docs/").unwrap();
        let brief: Vec<_> = hits.iter().map(|hit| (hit.title.as_str(), hit.address.as_str(), hit.content.as_str())).collect();
        assert_eq!(brief, [
            ("Guide > A & B", "https://a.example/x#y", ""),
            ("Auth", "https://home.example/docs/guides/auth", "Sign \\*in\\*"),
            ("Session", "https://home.example/docs/docs/s", "**Der** \\<b\\>"),
            ("Basics", "https://home.example/docs/manual/p#top", ""),
            ("oak", "https://home.example/docs/oak", "Привет"),
            ("Eins > Zwei", "https://home.example/docs/x", ""),
            ("https://home.example/docs/javascript:alert(1)", "https://home.example/docs/javascript:alert(1)", ""),
        ]);
        for bad in [json!({}), json!([]), json!({"hits": 3})] {
            assert!(super::hits(&bad, "https://a.example").is_err());
        }
    }

    #[test]
    fn site_parameters_join_the_search() {
        let (_, sites) = sites::of("deno").unwrap();
        assert_eq!(body(&sites[0], json!({"query": "a"})), json!({"query": "a", "filters": "kind:paragraph"}));
        assert_eq!(body(&sites[1], json!({"query": "a"})), json!({"query": "a"}));
    }

    #[test]
    fn titles_win_in_page_lists() {
        let page = |title: &str, description: &str| Page { section: "S".into(), title: title.into(), address: "https://a.example/p.md".into(), description: description.into() };
        let pages = [page("Other", "about caching"), page("Caching", "")];
        let found = listed(&pages, "CACHING");
        assert_eq!(found.iter().map(|hit| hit.title.as_str()).collect::<Vec<_>>(), ["S > Caching", "S > Other"]);
        assert_eq!(found[0].address, "https://a.example/p");
        assert_eq!((listed(&pages, "").len(), listed(&pages, "zzz").len()), (2, 0));
    }
}
