//! WebGlossary: the term list of webglossary.info, with definitions read from each term's page.
use crate::{
    docs::{self, Listing, Step},
    html::{self, Token},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: &str = "https://webglossary.info";
const LIMIT: usize = 8 * 1024 * 1024;

/// Links to terms inside `html` as (title, address).
fn terms(html: &str) -> Vec<(String, String)> {
    let mut found = vec![];
    let mut link: Option<(String, String)> = None;
    for token in html::tokens(html) {
        match token {
            Token::Open(tag) if tag.name == "a" => {
                let slug = tag.attr("href").and_then(|href| {
                    let slug = href.strip_prefix(SITE).unwrap_or(&href).strip_prefix("/terms/")?.trim_matches('/').to_owned();
                    (!slug.is_empty() && !slug.contains(['/', '?', '#', '.'])).then_some(slug)
                });
                link = slug.map(|slug| (String::new(), slug));
            }
            Token::Text(raw) => {
                if let Some((title, _)) = &mut link {
                    title.push_str(&html::decode(raw));
                }
            }
            Token::Close(name) if name == "a" => {
                if let Some((title, slug)) = link.take().filter(|(title, _)| !title.trim().is_empty()) {
                    found.push((ui::clean_line(&title, 300), slug));
                }
            }
            _ => {}
        }
    }
    found
}

async fn index() -> Result<Vec<Value>, String> {
    let page = docs::get(&format!("{SITE}/terms/"), LIMIT).await?;
    let list = html::inner(&page, |tag| tag.name == "main").unwrap_or(&page);
    let found: Vec<Value> = terms(list).into_iter().map(|(title, slug)| json!({"title": title, "keywords": slug, "slug": slug})).collect();
    if found.is_empty() {
        return Err("The term list of WebGlossary.info has changed, so no terms were found".into());
    }
    Ok(found)
}

fn term_url(slug: &str) -> String {
    format!("{SITE}/terms/{slug}/")
}

/// The definitions of a term page and the terms it is related to.
fn definition(page: &str, url: &str) -> Option<(String, Vec<(String, String)>)> {
    let main = html::inner(page, |tag| tag.name == "main")?;
    let text = html::markdown(html::inner(main, |tag| tag.name == "ul")?, url, "");
    let more = html::inner(main, |tag| tag.name == "ol").unwrap_or_default();
    // The list goes on with the neighbours of the term and a random one.
    let related = more.split("<li>").find(|item| item.trim_start().starts_with("Related term")).map(terms).unwrap_or_default();
    (!text.is_empty()).then_some((text, related))
}

async fn show_list(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    let query = ui::text(state, "query").trim().to_owned();
    let mut view = ui::View::default();
    let website = match query.is_empty() {
        true => format!("{SITE}/"),
        false => format!("{SITE}/search/{}", sdk::encode_component(&query)),
    };
    let mut listing = Listing {
        title: "WebGlossary",
        placeholder: "Search web development terms",
        nothing: "No terms",
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, "terms", force, index()).await {
        Ok(loaded) => loaded,
        Err(reason) => return docs::show_failure(view, state, listing, &reason, &website),
    };
    listing.warning = loaded.warning;
    if !query.is_empty() {
        listing.shared.push(view.action("Search the Full Text", "open", website));
    }
    docs::show_list(view, state, listing, docs::list(&loaded.data), |view, term| {
        let (title, slug) = (ui::text(term, "title"), ui::text(term, "slug"));
        let mut actions = vec![view.action("Show Definition", "term", json!({"title": title, "slug": slug}))];
        actions.extend(view.link_actions("Open Definition in Browser", "Copy Definition URL", &term_url(slug)));
        ui::list_item(slug, title, "", None, actions)
    })
}

async fn show_term(state: &mut Value, force: bool) -> Value {
    let screen = state["screen"].clone();
    let (title, url) = (ui::text(&screen, "title"), term_url(ui::text(&screen, "slug")));
    let mut view = ui::View::default();
    let result = docs::page(&url, LIMIT, force)
        .await
        .and_then(|page| definition(&page, &url).ok_or_else(|| "This page has no definition, or the website has changed".into()));
    let mut actions = view.link_actions("Open Definition in Browser", "Copy Definition URL", &url);
    let mut facts = vec![];
    let markdown = match result {
        Ok((text, related)) => {
            for (title, slug) in related.iter().take(12) {
                actions.push(view.action(&format!("Show \"{title}\""), "term", json!({"title": title, "slug": slug})));
                facts.extend(docs::fact_link("Related", title, &term_url(slug)));
            }
            actions.push(view.action("Refresh", "refresh", Value::Null));
            format!("# {}\n\n{text}\n\nFrom WebGlossary\\.info, licensed CC BY\\-SA 4\\.0\\.", ui::escape_markdown(title))
        }
        Err(reason) => {
            actions.insert(0, view.action("Refresh", "refresh", Value::Null));
            docs::failure_text("Could not load this definition", &reason)
        }
    };
    docs::show_page(view, state, title, &markdown, actions, facts)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, data) if verb == "term" => {
            let screen = json!({"page": true, "title": data["title"], "slug": data["slug"]});
            // Following related terms replaces the page, so Back always returns to the list.
            if state["screen"].is_object() {
                state["screen"] = screen;
            } else {
                docs::push(state, screen);
            }
            false
        }
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    if state["screen"].is_object() {
        return Ok(show_term(state, force).await);
    }
    Ok(show_list(ctx, state, force).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms_are_read_from_the_list() {
        let page = "<ol><li><a href=/terms/net/>.NET</a><li><a href=\"https://webglossary.info/terms/a-b/\">A &amp; B</a>\
            <li><a href=/terms/>All</a><li><a href=/about/>About</a><li><a href=/terms/x/></a></ol>";
        assert_eq!(terms(page), [(".NET".to_owned(), "net".to_owned()), ("A & B".to_owned(), "a-b".to_owned())]);
    }

    #[test]
    fn a_term_page_gives_definitions_and_related_terms() {
        let page = "<header><ul><li>menu</ul></header><main><ul><li>First. \u{2190} <a href=https://w.example/A>Wiki</a><li>Second</ul>\
            <ol><li>Related terms: <a href=/terms/aria/>ARIA</a> <li>Previous term: <a href=/terms/zed/>Zed</a></ol></main>";
        let (text, related) = definition(page, SITE).unwrap();
        assert_eq!(text, "- First\\. \u{2190} [Wiki](https://w.example/A)\n- Second");
        assert_eq!(related, [("ARIA".to_owned(), "aria".to_owned())]);
        assert!(definition("<main><p>Moved</main>", SITE).is_none() && definition("", SITE).is_none());
    }
}
