//! Raycast Manual: lists the pages of manual.raycast.com and shows them. The site publishes both the
//! list and every page as Markdown for programs.
use crate::kit::{self, Listing, Next, Page, Panel, Shelf, Source};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Mutex};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const SITE: &str = "https://manual.raycast.com/";
const LIST: Source = Source { url: "https://manual.raycast.com/llms.txt", file: "manual.txt", hours: 24, limit: 4 * 1024 * 1024 };

static PAGES: Shelf<Vec<Page>> = Mutex::new(BTreeMap::new());

/// Pages of the manual itself, with the address for a browser.
fn pages(bytes: &[u8]) -> Result<Vec<Page>, String> {
    let mut pages = kit::page_list(bytes)?;
    // The whole manual in one file is no page.
    pages.retain(|page| page.address.starts_with(SITE) && !page.address.ends_with(".txt"));
    for page in &mut pages {
        page.address = page.address.trim_end_matches(".md").to_owned();
    }
    if pages.is_empty() { Err("The page list of the manual cannot be read".into()) } else { Ok(pages) }
}

async fn show(ctx: &ExtensionContext, state: &mut Value, again: bool) -> CoreResult {
    let (mut view, mut rows, mut trouble, mut note) = (View::default(), vec![], None, None);
    match kit::load(ctx, &PAGES, LIST, again, pages).await {
        Err(reason) => trouble = Some(reason),
        Ok((pages, remark)) => {
            note = remark;
            let search = kit::search(state);
            let found = pages.iter().filter(|page| kit::matches(search, &format!("{} {} {}", page.title, page.section, page.address)));
            for page in found.take(500) {
                let read = view.act("Read Here", "read", json!([page.title, page.address]));
                let actions = [vec![read], kit::link_actions(&mut view, &page.address)].concat();
                view.shortcut(&actions[2], ".", false);
                let section = if page.section.is_empty() { "Other" } else { &page.section };
                rows.push((section.to_owned(), kit::with_icon(ui::list_item(&page.address, &page.title, "", None, actions), "raycast-book")));
            }
        }
    }
    let ways = vec![view.act("Open Manual in Browser", "open", SITE)];
    let listing = Listing {
        title: "Raycast Manual",
        hint: "Search the Raycast Manual",
        rows: kit::sections(rows),
        empty: match &trouble {
            Some(reason) => ("The Manual Cannot Be Loaded", reason),
            None => ("Nothing Found", "No page of the manual has these words in its title."),
        },
        ways,
        ..Default::default()
    };
    let reply = kit::finish(view, state, listing);
    Ok(note.into_iter().fold(reply, |reply, note| kit::with_notice(reply, &note, false)))
}

/// The text of a page. Every page starts with its title.
fn readable(text: &str, title: &str) -> Result<String, String> {
    let text = text.trim();
    // An error page of the site is HTML.
    if text.is_empty() || text.starts_with("<!") || text.starts_with("<html") {
        return Err("This page has no readable text. Open it in the browser instead.".into());
    }
    let text = if text.starts_with("# ") { text.to_owned() } else { format!("# {}\n\n{text}", ui::escape_markdown(title)) };
    Ok(text.replace("](/", &format!("]({SITE}")))
}

async fn read(state: &mut Value) -> CoreResult {
    let (title, address) = (ui::clean_line(state["page"][0].as_str().unwrap_or_default(), 200), state["page"][1].as_str().unwrap_or_default().to_owned());
    let loaded = async { readable(&web::Request::get(format!("{address}.md")).follow().send().await?.success()?.text(), &title) };
    let (mut view, loaded) = (View::default(), loaded.await);
    let mut actions = kit::link_actions(&mut view, &address);
    view.shortcut(&actions[1], ".", false);
    let markdown = match loaded {
        Ok(text) => {
            let copy = view.act("Copy as Markdown", "copy", text.clone());
            view.shortcut(&copy, "c", true);
            actions.push(copy);
            text
        }
        Err(reason) => {
            actions.insert(0, view.act("Refresh", "refresh", Value::Null));
            format!("# {}\n\n{}", ui::escape_markdown(&title), ui::escape_markdown(&reason))
        }
    };
    actions.push(view.act("Back to the List", "back", Value::Null));
    let back = view.hook("back", Value::Null);
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    Ok(view.finish(state, &title, root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let again = match kit::begin(ctx, op, payload, state).await {
        Next::Done(result) => return result,
        Next::Draw(again) => again,
        Next::Act(verb, data) => {
            state["page"] = if verb == "read" { data } else { Value::Null };
            false
        }
    };
    if state["page"].is_array() { read(state).await } else { show(ctx, state, again).await }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pages_of_the_manual_count() {
        let text = "## Full\n- [All](https://manual.raycast.com/llms-full.txt)\n## Basics\n- [Search Bar](https://manual.raycast.com/search-bar.md): x\n- [API](https://developers.raycast.com/a.md)";
        let pages = pages(text.as_bytes()).unwrap();
        assert_eq!((pages.len(), pages[0].address.as_str(), pages[0].section.as_str()), (1, "https://manual.raycast.com/search-bar", "Basics"));
        assert!(super::pages(b"- [API](https://developers.raycast.com/a.md)").is_err());
    }

    #[test]
    fn a_page_gets_a_title_and_whole_links() {
        assert_eq!(readable("Text [a](/b)", "Т_1").unwrap(), "# Т\\_1\n\nText [a](https://manual.raycast.com/b)");
        assert_eq!(readable(" # Own\n", "x").unwrap(), "# Own");
        assert!(readable("<!DOCTYPE html>", "x").is_err() && readable(" ", "x").is_err());
    }
}
