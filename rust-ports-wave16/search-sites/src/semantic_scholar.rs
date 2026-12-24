//! Semantic Scholar: paper search, details, and BibTeX from doi.org.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.semanticscholar.org/graph/v1/paper/search";
const FIELDS: &str = "url,abstract,authors,title,citationCount,externalIds,venue,year";

fn search_page(query: &str) -> String {
    kit::link("https://www.semanticscholar.org/search", &[("q", query), ("sort", "relevance")])
}

/// One paper, reduced to what is shown.
fn paper(raw: &Value) -> Option<Value> {
    let id = ui::text(raw, "paperId");
    if id.is_empty() {
        return None;
    }
    let link = web::safe_link(ui::text(raw, "url"));
    let link = link.unwrap_or_else(|| format!("https://www.semanticscholar.org/paper/{}", sdk::encode_component(id)));
    let names = kit::list(&raw["authors"]).iter().filter_map(|a| a["name"].as_str());
    let names: Vec<_> = names.take(100).map(|name| ui::clean_line(name, 200)).collect();
    Some(json!({
        "id": id, "url": link, "authors": names,
        "title": ui::clean_line(ui::text(raw, "title"), 500),
        "abstract": ui::bounded(ui::text(raw, "abstract"), 20_000),
        "venue": ui::clean_line(ui::text(raw, "venue"), 300),
        "year": raw["year"].as_i64(), "citations": raw["citationCount"].as_u64(),
        "doi": ui::clean_line(ui::text(&raw["externalIds"], "DOI"), 300),
    }))
}

async fn search(query: &str) -> Result<Value, kit::Fault> {
    if query.is_empty() {
        return Ok(json!([]));
    }
    let address = kit::link(API, &[("query", query), ("fields", FIELDS), ("limit", "25")]);
    let reply = web::Request::get(address).send().await?;
    if reply.status == 429 {
        return Err("Semantic Scholar shares one limit among everyone without a key, and it is used up. Refresh in a few seconds.".into());
    }
    let answer = kit::lenient_json(&reply.success()?)?;
    match &answer["data"] {
        Value::Array(papers) => Ok(papers.iter().filter_map(paper).collect()),
        // Without results the answer has only a total.
        _ if answer["total"] == 0 => Ok(json!([])),
        _ => Err("Semantic Scholar answered in an unknown format".into()),
    }
}

async fn bibtex(ctx: &ExtensionContext, doi: &str) -> CoreResult {
    let path = doi.split('/').map(sdk::encode_component).collect::<Vec<_>>().join("/");
    let request = web::Request::get(format!("https://doi.org/{path}")).header("Accept", "application/x-bibtex");
    let reply = request.follow().limit(1024 * 1024).timeout(15).send().await?;
    if reply.status == 404 {
        return Err("doi.org has no BibTeX entry for this paper".into());
    }
    let text = reply.success()?.text();
    let entry = text.trim();
    // Some publishers answer with a web page instead.
    if !entry.starts_with('@') {
        return Err("doi.org has no BibTeX entry for this paper".into());
    }
    ui::copy_text(ctx, entry, "BibTeX copied to the clipboard").await
}

fn count(value: &Value) -> String {
    value.as_u64().map_or_else(|| "unknown".into(), |n| n.to_string())
}

fn doi_actions(view: &mut ui::View, paper: &Value) -> Vec<String> {
    let doi = ui::text(paper, "doi");
    if doi.is_empty() {
        return vec![];
    }
    vec![view.action("Copy DOI", "copy", doi), view.action("Copy BibTeX", "bibtex", doi)]
}

fn draw_list(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let papers = kit::list(&state["papers"]);
    let children = if state["fault"].is_object() {
        kit::fault_list(&mut view, "Could not search papers", &state["fault"])
    } else if query.is_empty() {
        ui::empty("List.EmptyView", "Search papers", "Type a title, a topic or an author", &[])
    } else if papers.is_empty() {
        let ids = [kit::refresh(&mut view)];
        ui::empty("List.EmptyView", "No papers found", "Try fewer or other words", &ids)
    } else {
        let rows = papers.iter().enumerate().map(|(index, paper)| {
            let (title, link) = (ui::text(paper, "title"), ui::text(paper, "url"));
            let mut ids = vec![
                view.action("Show Details", "show", index),
                view.action("Open Paper in Browser", "open", link),
                view.action("Open Search in Browser", "open", search_page(&query)),
                view.action("Copy Title", "copy", title),
                view.action("Copy URL", "copy", link),
            ];
            ids.extend(doi_actions(&mut view, paper));
            let year = paper["year"].as_i64().map(|year| format!("{year}, ")).unwrap_or_default();
            let subtitle = format!("{year}{} citations", count(&paper["citations"]));
            let mut row = kit::row(ui::text(paper, "id"), "Document", title, &subtitle, ids);
            let authors = kit::list(&paper["authors"]);
            let first = authors.first().and_then(Value::as_str).unwrap_or_default();
            kit::note(&mut row, &if authors.len() > 1 { format!("{first} et al.") } else { first.to_owned() });
            row
        });
        let rows: Vec<_> = rows.collect();
        ui::section(&format!("{} papers", rows.len()), rows)
    };
    let props = kit::own_search("Search papers", &query);
    kit::finish(view, state, "Semantic Scholar", ui::node("List", props, vec![children]))
}

fn draw_paper(state: &mut Value, index: usize) -> Value {
    let paper = state["papers"][index].clone();
    let mut view = ui::View::default();
    let (title, id) = (ui::text(&paper, "title"), ui::text(&paper, "id"));
    let mut ids = vec![
        view.action("Open in Browser", "open", ui::text(&paper, "url")),
        view.action("Open in Connected Papers", "open", format!("https://www.connectedpapers.com/main/{}", sdk::encode_component(id))),
    ];
    ids.extend(doi_actions(&mut view, &paper));
    let shown = |text: &str| if text.trim().is_empty() { "Not available".to_owned() } else { text.to_owned() };
    let abstract_text = ui::escape_markdown(&shown(ui::text(&paper, "abstract")));
    let mut root = kit::page(&format!("# {}\n\n{abstract_text}", ui::escape_markdown(title)), ids);
    let label = |title: &str, text: &str| ui::node("Detail.Metadata.Label", json!({"title": title, "text": shown(text)}), vec![]);
    let authors: Vec<_> = kit::list(&paper["authors"]).iter().filter_map(Value::as_str).collect();
    let year = paper["year"].as_i64().map(|year| year.to_string()).unwrap_or_default();
    let mut facts = vec![
        label("Authors", &authors.join(", ")),
        label("Year", &year),
        label("Citations", &count(&paper["citations"])),
        label("Venue", ui::text(&paper, "venue")),
    ];
    if !ui::text(&paper, "doi").is_empty() {
        facts.push(label("DOI", ui::text(&paper, "doi")));
    }
    root["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
    root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    kit::finish(view, state, "Paper", root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut searching = false;
    match op {
        kit::RUN | kit::SEARCH => {
            *state = json!({"query": kit::searched_text(payload)});
            searching = true;
            if op == kit::SEARCH && state["query"] != "" {
                kit::typing_pause().await;
            }
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "bibtex" => return bibtex(ctx, data.as_str().unwrap_or_default()).await,
                "show" => state["shown"] = data,
                "back" => state["shown"] = Value::Null,
                "refresh" => searching = true,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    if searching {
        let found = search(ui::text(state, "query")).await;
        kit::keep(state, "papers", found);
    }
    let shown = state["shown"].as_u64().and_then(|n| usize::try_from(n).ok());
    Ok(match shown.filter(|n| *n < kit::list(&state["papers"]).len()) {
        Some(index) => draw_paper(state, index),
        None => draw_list(state),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn papers_survive_missing_facts() {
        let bare = paper(&json!({"paperId": "ab/c", "title": null, "authors": null, "year": null, "externalIds": null})).unwrap();
        assert_eq!(bare["url"], "https://www.semanticscholar.org/paper/ab%2Fc");
        assert_eq!((&bare["year"], &bare["doi"], &bare["authors"]), (&Value::Null, &json!(""), &json!([])));
        assert!(paper(&json!({})).is_none());
        let mut state = json!({"query": "x", "papers": [bare]});
        assert_eq!(draw_list(&mut state)["root"]["children"][0]["children"][0]["props"]["title"], "Untitled");
        let detail = draw_paper(&mut state, 0);
        assert!(ui::text(&detail["root"]["props"], "markdown").contains("Not available"));
    }
}
