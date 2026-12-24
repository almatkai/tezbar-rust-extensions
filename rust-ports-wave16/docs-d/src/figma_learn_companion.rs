//! Figma Learn: live search in the help center of Figma, and its release notes.
use crate::{
    docs::{self, Listing, Loaded, Step},
    feed::{self, Feed},
    html,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

const HELP: &str = "https://help.figma.com";
/// An answer holds the full text of 25 articles.
const ANSWER_LIMIT: usize = 12 * 1024 * 1024;

/// Shown before anything is typed: section, title, topic and place in the help center.
const TOPICS: [(&str, &str, &str, &str); 8] = [
    ("Featured Topics", "Mini projects", "Get started", "sections/13148624530967"),
    ("Featured Topics", "Auto layout", "Layout", "articles/360040451373"),
    ("Featured Topics", "Text", "Typography", "articles/360039956434"),
    ("Featured Topics", "Variables and collections", "Variables", "articles/15145852043927"),
    ("Featured Topics", "Dev Mode", "Dev Mode", "articles/15023124644247"),
    ("Featured Topics", "Billing", "Billing", "articles/29717597009431"),
    ("More", "Troubleshooting", "", "sections/1500000378401"),
    ("More", "More resources", "", "categories/6448726686615"),
];

/// Names of products that release notes mention.
const PRODUCTS: [&str; 9] =
    ["FigJam", "Dev Mode", "Figma Slides", "Figma Sites", "Figma Make", "Figma Buzz", "Figma Draw", "Figma Weave", "Figma"];

static UPDATES: Feed = Feed {
    store: "updates",
    title: "Figma Updates",
    placeholder: "Search updates",
    address: "https://www.figma.com/release-notes/feed/atom.xml",
    website: "https://www.figma.com/release-notes/",
    describe,
};

fn describe(entry: &mut Value) {
    let text = format!("{} {}", ui::text(entry, "title"), html::text(ui::text(entry, "html"))).to_lowercase();
    let mut products: Vec<&str> = PRODUCTS.into_iter().filter(|name| text.contains(&name.to_lowercase())).collect();
    // "Figma" alone says nothing next to a product of its own.
    if products.len() > 1 {
        products.retain(|name| *name != "Figma");
    }
    entry["subtitle"] = if products.is_empty() { "Figma".into() } else { products.join(", ").into() };
    entry["icon"] = "\u{1f4e3}".into();
}

fn topics() -> Vec<Value> {
    TOPICS
        .iter()
        .map(|(section, title, topic, place)| {
            json!({"section": section, "title": title, "note": topic, "url": format!("{HELP}/hc/en-us/{place}")})
        })
        .collect()
}

/// The names of all sections, to say where an article belongs.
async fn sections() -> Result<Vec<Value>, String> {
    let mut found = vec![];
    for page in 1..=10 {
        let data = docs::get_json(&format!("{HELP}/api/v2/help_center/en-us/sections.json?per_page=100&page={page}"), ANSWER_LIMIT).await?;
        let rows = docs::list(&data["sections"]);
        found.extend(rows.iter().map(|s| json!({"id": s["id"], "name": ui::clean_line(ui::text(s, "name"), 200)})));
        if data["next_page"].is_null() {
            break;
        }
    }
    if found.is_empty() {
        return Err("The help center lists no sections".into());
    }
    Ok(found)
}

fn articles(answer: &Value, sections: &[Value]) -> Vec<Value> {
    let row = |article: &Value| {
        let section = sections.iter().find(|s| !s["id"].is_null() && s["id"] == article["section_id"]);
        json!({
            "title": ui::clean_line(ui::text(article, "title"), 300),
            "note": section.map(|s| ui::text(s, "name")).unwrap_or_default(),
            "url": ui::text(article, "html_url"),
        })
    };
    docs::unique(docs::list(&answer["results"]).iter().map(row).collect())
}

async fn find(ctx: &ExtensionContext, query: &str) -> Result<Vec<Value>, String> {
    let mut url = Url::parse(&format!("{HELP}/api/v2/help_center/articles/search")).map_err(|_| "Invalid address")?;
    url.query_pairs_mut().append_pair("query", query);
    let (answer, sections) =
        tokio::join!(docs::get_json(url.as_str(), ANSWER_LIMIT), docs::cached(ctx, "sections", 7, false, sections()));
    let answer = answer?;
    if !answer["results"].is_array() {
        return Err("The help center answered with something unexpected".into());
    }
    // Without the section names the articles are still useful.
    let sections = sections.map(|loaded| loaded.data).unwrap_or_default();
    Ok(articles(&answer, docs::list(&sections)))
}

async fn search(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(_) => {}
        Step::Verb(..) => return Ok(sdk::unchanged()),
    }
    let query = ui::text(state, "query").to_owned();
    let listing = Listing {
        title: "Figma Learn",
        placeholder: "Search the Figma help center",
        nothing: "No topics",
        // The topics are part of this extension; only a search asks the server.
        offline: query.is_empty(),
        ..Listing::default()
    };
    let start = async { Ok(Loaded { data: Value::Array(topics()).into(), warning: None }) };
    crate::search::show(ui::View::default(), state, listing, "https://help.figma.com/hc/en-us", start, find(ctx, &query)).await
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "search" => search(ctx, op, payload, state).await,
        "updates" => feed::handle(ctx, op, payload, state, &UPDATES).await,
        _ => Err("Unknown command".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn articles_name_their_section() {
        let answer = json!({"results": [
            {"title": "Auto  layout \u{1f642}", "html_url": "https://help.figma.com/a", "section_id": 7},
            {"title": "Other", "html_url": "https://help.figma.com/b", "section_id": 8},
            {"title": "No link", "section_id": 7},
            {"title": "Bad", "html_url": "javascript:x"},
        ]});
        assert_eq!(
            articles(&answer, &[json!({"id": 7, "name": "Layout"})]),
            [
                json!({"title": "Auto layout \u{1f642}", "note": "Layout", "url": "https://help.figma.com/a"}),
                json!({"title": "Other", "note": "", "url": "https://help.figma.com/b"}),
            ]
        );
        assert!(articles(&json!({"results": 5}), &[]).is_empty());
    }

    #[test]
    fn updates_name_their_products() {
        let products = |title: &str, html: &str| {
            let mut entry = json!({"title": title, "html": html});
            describe(&mut entry);
            ui::text(&entry, "subtitle").to_owned()
        };
        assert_eq!(products("Voting", "<p>in figjam and <b>Figma Slides</b></p>"), "FigJam, Figma Slides");
        assert_eq!(products("New in Figma", ""), "Figma");
        assert_eq!(products("Pens", "sharper"), "Figma");
    }

    #[test]
    fn topics_can_be_opened() {
        assert_eq!(docs::unique(topics()).len(), TOPICS.len());
    }
}
