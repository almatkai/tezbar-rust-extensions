//! ArXiv: search papers, open them in any form and copy citations.
use crate::{
    citations::{self, STYLES},
    shared::{self, cached, change_top, chosen, clip, line, list, pop, query, show, top, Step},
};
use chrono::{DateTime, Utc};
use regex::Regex;
use roxmltree::{Document, Node};
use serde_json::{json, Value};
use std::sync::{Arc, LazyLock};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://export.arxiv.org/api/query";
const STYLE_KEY: &str = "selectedCitationStyle";
const CATEGORIES: [(&str, &str); 9] = [
    ("", "All"),
    ("phys", "Physics"),
    ("math", "Mathematics"),
    ("cs", "Computer Science"),
    ("q-bio", "Quantitative Biology"),
    ("q-fin", "Quantitative Finance"),
    ("stat", "Statistics"),
    ("eess", "Electrical Engineering and Systems Science"),
    ("econ", "Economics"),
];

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("a valid pattern")
}

static ID: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(?:\d{4}\.\d{4,5}|[A-Za-z-]+(?:\.[A-Za-z0-9_]+)?/\d{7})(?:v\d+)?$"));
static VENUE_END: LazyLock<Regex> = LazyLock::new(|| pattern(r"\s+\d{4}(?:\s|$)|\s+\d+[,:]|\s+\("));
static PAGES: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(\d{1,6})\s*pages?"));
static CONFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)\b(?:NeurIPS|ICML|ICLR|CVPR|ECCV|ICCV|ACL|EMNLP|NAACL|AAAI|IJCAI|KDD|WWW|SIGIR|CIKM|RecSys|WSDM|COLING)\b(?:\s+\d{4})?")
});

/// The id is used in addresses and file names; one of an unknown kind loses everything special.
fn paper_id(address: &str) -> String {
    let raw = address.split_once("/abs/").map_or(address, |(_, id)| id);
    if ID.is_match(raw) {
        return raw.to_owned();
    }
    let kept: String = raw.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '-')).take(100).collect();
    kept.split('/').filter(|part| !part.is_empty() && !part.contains("..")).collect::<Vec<_>>().join("/")
}

fn children<'a, 'i>(entry: Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    entry.children().filter(move |node| node.tag_name().name() == name)
}

fn text(entry: Node, name: &'static str) -> String {
    let words = children(entry, name).next().and_then(|node| node.text()).unwrap_or_default();
    ui::clean_line(words, 1000)
}

fn paper(entry: Node) -> Value {
    let id = paper_id(&text(entry, "id"));
    let pdf = children(entry, "link").find(|link| link.attribute("type") == Some("application/pdf")).and_then(|link| link.attribute("href"));
    // The feed gives links without encryption.
    let pdf = pdf.map(|link| link.replacen("http://", "https://", 1)).and_then(|link| web::safe_link(&link)).unwrap_or_default();
    let categories: Vec<&str> = children(entry, "category").filter_map(|node| node.attribute("term")).take(20).collect();
    let authors: Vec<String> = children(entry, "author").map(|node| text(node, "name")).filter(|name| !name.is_empty()).take(200).collect();
    json!({
        "abstract": format!("https://arxiv.org/abs/{id}"),
        "id": id,
        "title": text(entry, "title"),
        "authors": authors,
        "published": text(entry, "published"),
        "categories": categories,
        "pdf": pdf,
        "doi": text(entry, "doi"),
        "comment": text(entry, "comment"),
        "journal": text(entry, "journal_ref"),
    })
}

fn parse(xml: &str) -> Result<Value, String> {
    let unreadable = "arXiv sent an answer Tezbar could not read";
    let document = Document::parse(xml).map_err(|_| unreadable)?;
    let feed = document.root_element();
    if feed.tag_name().name() != "feed" {
        return Err(unreadable.into());
    }
    let entries: Vec<Node> = children(feed, "entry").take(100).collect();
    // A search that arXiv rejects comes back as one entry that says why.
    if let Some(problem) = entries.iter().find(|entry| text(**entry, "id").contains("/api/errors")) {
        return Err(format!("arXiv did not accept the search: {}", clip(&line(&text(*problem, "summary")), 200)));
    }
    Ok(Value::Array(entries.into_iter().map(paper).collect()))
}

async fn load(search: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let options = [("search_query", search), ("sortBy", "relevance"), ("sortOrder", "descending"), ("max_results", "30")];
    let url = Url::parse_with_params(API, options).map_err(|_| "Invalid address")?;
    cached(url.as_str(), fresh, async {
        let reply = web::Request::get(url.as_str()).timeout(18).send().await?;
        if reply.status == 400 {
            return parse(&reply.text());
        }
        parse(&reply.success()?.text())
    })
    .await
}

fn color(category: &str) -> &'static str {
    match category.split('.').next().unwrap_or_default() {
        "physics" => "blue",
        "math" => "green",
        "cs" => "red",
        "q-bio" => "yellow",
        "q-fin" | "eess" => "purple",
        "stat" => "orange",
        "econ" => "magenta",
        _ => "secondary",
    }
}

/// "3 days ago"
fn ago(date: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let minutes = (now - date).num_minutes().max(0);
    let (number, unit) = match minutes {
        0 => return "just now".into(),
        1..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        1440..43_200 => (minutes / 1440, "day"),
        43_200..525_600 => (minutes / 43_200, "month"),
        _ => (minutes / 525_600, "year"),
    };
    if number == 1 { format!("1 {unit} ago") } else { format!("{number} {unit}s ago") }
}

/// Where the paper was published, and how many pages it has.
fn publication(paper: &Value) -> Vec<String> {
    let (journal, comment) = (ui::text(paper, "journal"), ui::text(paper, "comment"));
    let journal = VENUE_END.split(journal).next().unwrap_or_default().trim();
    let named = Some(journal.to_owned()).filter(|name| !name.is_empty() && name.chars().count() <= 50);
    let venue = named.or_else(|| CONFERENCE.find(comment).map(|found| found.as_str().to_owned()));
    let pages = PAGES.captures(comment).and_then(|found| found[1].parse::<u32>().ok()).filter(|pages| (1..1000).contains(pages));
    venue.into_iter().chain(pages.map(|pages| if pages == 1 { "1 page".into() } else { format!("{pages} pages") })).collect()
}

fn paper_row(view: &mut ui::View, paper: &Value, index: usize, style: &str, facts: &[String]) -> Value {
    let id = ui::text(paper, "id");
    let link = ui::text(paper, "abstract");
    let pdf = ui::text(paper, "pdf");
    let mut actions = vec![
        view.action("Open Abstract", "open", link),
        view.action("Open HTML (if available)", "open", format!("https://ar5iv.org/abs/{id}")),
        view.action("Download LaTeX Source", "open", format!("https://arxiv.org/e-print/{id}")),
    ];
    if !pdf.is_empty() {
        actions.push(view.action("Open PDF", "open", pdf));
    }
    actions.push(view.action("Copy Abstract Link", "copy", link));
    if !pdf.is_empty() {
        actions.push(view.action("Copy PDF Link", "copy", pdf));
    }
    actions.push(view.action("Copy BibTeX", "copy", citations::bibtex(paper)));
    let name = citations::style_name(style).unwrap_or_default();
    actions.push(view.action(&format!("Copy Citation ({name})"), "copy", citations::citation(paper, style)));
    actions.push(view.action("Select Citation Style", "push", json!({"styles": true})));
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let authors = list(&paper["authors"]);
    let first = authors.first().map(show).unwrap_or_else(|| "Unknown".into());
    let more = if authors.len() > 1 { " et al." } else { "" };
    let subtitle = format!("{first}{more} ({})", citations::year(paper));
    let mut row = shared::row(&format!("{index}-{id}"), ui::text(paper, "title"), &subtitle, "", facts, &actions);
    let category = list(&paper["categories"]).first().and_then(Value::as_str).unwrap_or_default();
    row["props"]["icon"] = json!({"source": "●", "tintColor": color(category)});
    row
}

async fn saved(ctx: &ExtensionContext) -> Value {
    sdk::read_store(ctx, "settings").await.unwrap_or_default()
}

fn current_style(saved: &Value) -> &'static str {
    STYLES.iter().map(|(_, id, _)| *id).find(|id| saved[STYLE_KEY] == *id).unwrap_or(citations::DEFAULT)
}

async fn draw_papers(ctx: &ExtensionContext, payload: &Value, state: &mut Value, fresh: bool) -> CoreResult {
    let (search, category) = (query(state), show(&top(state)["category"]));
    let mut view = ui::View::default();
    let menu = shared::menu(&mut view, "Category", &category, "category", Value::Null, &CATEGORIES);
    if search.is_empty() {
        let hint = "Type a title, an author or words from the abstract.";
        return Ok(shared::notice(state, view, "Search arXiv", hint, &[], Some(menu)));
    }
    let papers = match load(&search, fresh).await {
        Ok(papers) => papers,
        Err(reason) => return Ok(shared::failed(state, view, "The search did not work", &reason, Some(menu))),
    };
    // Physics has many categories with names of their own, so choosing it filters nothing, as in
    // the original.
    let inside = |paper: &&Value| {
        matches!(category.as_str(), "" | "phys") || list(&paper["categories"]).iter().filter_map(Value::as_str).any(|name| name.split('.').next() == Some(category.as_str()))
    };
    let found: Vec<&Value> = list(&papers).iter().filter(inside).collect();
    if found.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        return Ok(shared::notice(state, view, "No papers found", "Try other words or another category.", &[refresh], Some(menu)));
    }
    let style = current_style(&saved(ctx).await);
    let details = shared::preference(payload, "accessoryDisplay") == "publicationInfo";
    let now = Utc::now();
    let mut rows = vec![];
    for (index, paper) in found.iter().enumerate() {
        let facts = if details { publication(paper) } else { citations::published(paper).map(|date| ago(date, now)).into_iter().collect() };
        rows.push(paper_row(&mut view, paper, index, style, &facts));
    }
    let heading = shared::count(rows.len(), "result");
    let props = json!({"searchBarAccessory": menu, "searchBarPlaceholder": "Search papers by title, author or abstract"});
    Ok(shared::finish(state, view, "Search arXiv", ui::node("List", props, vec![ui::section(&heading, rows)])))
}

async fn draw_styles(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let current = current_style(&saved(ctx).await);
    let mut view = ui::View::default();
    let mut sections: Vec<(&str, Vec<Value>)> = vec![];
    for (group, id, name) in STYLES {
        let action = view.action("Select Citation Style", "style", id);
        let (icon, note) = if id == current { ("raycast-checkmark", "Current") } else { ("", "") };
        let row = shared::row(id, name, "", icon, &[note.to_owned()], &[action]);
        match sections.last_mut().filter(|(last, _)| *last == group) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((group, vec![row])),
        }
    }
    let sections = sections.into_iter().map(|(group, rows)| ui::section(group, rows)).collect();
    shared::finish(state, view, "Citation Style", ui::node("List", json!({"searchBarPlaceholder": "Search citation styles"}), sections))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let known = |id: &str| CATEGORIES.iter().map(|(value, _)| *value).find(|value| *value == id);
    let root = if command == "select-citation-style" {
        json!({"styles": true})
    } else {
        json!({"q": "", "category": known(ui::text(&saved(ctx).await, "category")).unwrap_or_default()})
    };
    let mut done = None;
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(verb, data) => {
            if verb == "style" {
                let (id, name) = data.as_str().and_then(|id| Some((id, citations::style_name(id)?))).ok_or("Unknown citation style")?;
                shared::remember(ctx, "settings", STYLE_KEY, json!(id)).await?;
                done = Some(format!("Citation style set to {name}"));
                pop(state);
            } else if let Some(category) = chosen(payload).as_deref().and_then(known) {
                change_top(state, &json!({"category": category}));
                shared::remember(ctx, "settings", "category", json!(category)).await?;
            }
            false
        }
    };
    let reply = if top(state)["styles"] == true { draw_styles(ctx, state).await } else { draw_papers(ctx, payload, state, fresh).await? };
    Ok(match done {
        Some(message) => shared::say(reply, &message),
        None => reply,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xmlns:arxiv="http://arxiv.org/schemas/atom">
  <title>ArXiv Query</title>
  <entry>
    <id>http://arxiv.org/abs/1706.03762v7</id>
    <published>2017-06-12T17:57:34Z</published>
    <title>Attention Is
  All You Need &amp; More</title>
    <summary>Text</summary>
    <author><name>Ashish Vaswani</name></author>
    <author><name>Ноам Шазир</name><arxiv:affiliation>X</arxiv:affiliation></author>
    <arxiv:doi>10.1/x</arxiv:doi>
    <arxiv:comment>15 pages, 5 figures, NeurIPS 2017</arxiv:comment>
    <link href="http://arxiv.org/abs/1706.03762v7" rel="alternate" type="text/html"/>
    <link title="pdf" href="http://arxiv.org/pdf/1706.03762v7" rel="related" type="application/pdf"/>
    <category term="cs.CL" scheme="http://arxiv.org/schemas/atom"/>
    <category term="cs.LG" scheme="http://arxiv.org/schemas/atom"/>
  </entry>
</feed>"#;

    #[test]
    fn a_feed_becomes_papers() {
        let papers = parse(FEED).unwrap();
        assert_eq!(
            papers,
            json!([{"id": "1706.03762v7", "title": "Attention Is All You Need & More", "authors": ["Ashish Vaswani", "Ноам Шазир"], "published": "2017-06-12T17:57:34Z",
                "categories": ["cs.CL", "cs.LG"], "pdf": "https://arxiv.org/pdf/1706.03762v7", "abstract": "https://arxiv.org/abs/1706.03762v7",
                "doi": "10.1/x", "comment": "15 pages, 5 figures, NeurIPS 2017", "journal": ""}])
        );
        assert_eq!(parse("<feed xmlns=\"http://www.w3.org/2005/Atom\"/>"), Ok(json!([])));
        for bad in ["", "Rate exceeded.", "<html/>", "<feed><entry>"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let error = "<feed><entry><id>http://arxiv.org/api/errors#x</id><title>Error</title><summary>incorrect id</summary></entry></feed>";
        assert!(parse(error).unwrap_err().contains("incorrect id"));
    }

    #[test]
    fn ids_cannot_change_an_address() {
        for id in ["2301.12345", "2301.12345v2", "math.GT/0605123", "hep-th/9901001v1"] {
            assert_eq!(paper_id(&format!("http://arxiv.org/abs/{id}")), id);
        }
        assert_eq!(paper_id("http://arxiv.org/abs/../../etc/passwd"), "etc/passwd");
        assert_eq!(paper_id("http://arxiv.org/abs/1?x=1#y"), "1x1y");
    }

    #[test]
    fn publication_details_are_found() {
        let read = |journal: &str, comment: &str| publication(&json!({"journal": journal, "comment": comment}));
        assert_eq!(read("Phys. Rev. D 98, 030001 (2018)", "1 page"), ["Phys. Rev. D", "1 page"]);
        assert_eq!(read("Nature 2020", ""), ["Nature"]);
        assert_eq!(read(&"Ж".repeat(51), "Accepted at ICLR 2024, 12 Pages"), ["ICLR 2024", "12 pages"]);
        assert_eq!(read("", "a miracle, 5000 pages"), Vec::<String>::new());
    }

    #[test]
    fn time_is_told_in_words() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let back = |minutes| ago(now - chrono::TimeDelta::minutes(minutes), now);
        assert_eq!([back(-5), back(1), back(90), back(2 * 1440), back(60 * 1440), back(800 * 1440)], ["just now", "1 minute ago", "1 hour ago", "2 days ago", "2 months ago", "2 years ago"]);
    }
}
