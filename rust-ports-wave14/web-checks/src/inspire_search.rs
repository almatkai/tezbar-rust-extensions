//! INSPIRE HEP: papers of high-energy physics, their citations and references, and BibTeX.
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

use crate::{
    html,
    shared::{self, list, Message, Step},
};

const API: &str = "https://inspirehep.net/api/literature";
const SITE: &str = "https://inspirehep.net/literature";
const FIELDS: &str = "titles,collaborations,authors.full_name,earliest_date,citation_count,arxiv_eprints,\
publication_info,number_of_pages,abstracts,keywords,document_type,dois,imprints,external_system_identifiers";
const TITLE: &str = "Search INSPIRE HEP";
const SIZE: u64 = 9;
/// The service does not page beyond this many results.
const REACH: u64 = 10_000;
const ORDERS: [(&str, &str); 3] =
    [("mostrecent", "Most Recent"), ("leastrecent", "Least Recent"), ("mostcited", "Most Cited")];

fn order(wanted: &str) -> &'static str {
    ORDERS.iter().map(|(value, _)| *value).find(|value| *value == wanted).unwrap_or(ORDERS[0].0)
}

/// "Aad, Georges" as "G. Aad".
fn abbreviated(name: &str) -> String {
    let name = ui::clean_line(name, 200);
    match name.split_once(", ") {
        Some((last, first)) => match first.chars().next() {
            Some(initial) => format!("{initial}. {last}"),
            None => last.to_owned(),
        },
        None => name,
    }
}

fn people(authors: &[Value], collaborations: &str, most: usize) -> String {
    let names: Vec<String> = authors.iter().take(most).map(|a| abbreviated(ui::text(a, "full_name"))).collect();
    match authors.len() {
        0 => collaborations.to_owned(),
        n if n > most => format!("{} and {} more", names.join(", "), shared::thousands((n - most) as u64)),
        _ => names.join(", "),
    }
}

/// An arXiv number or DOI that can stand in an address.
fn identifier(value: &Value) -> Option<&str> {
    let text = value.as_str()?.trim();
    let safe = !text.is_empty()
        && text.len() <= 200
        && !text.contains("..")
        && !text.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#' | '\\'));
    safe.then_some(text)
}

/// The scan of a preprint in the library of KEK: `87-12-345` is `1987/8712/8712345.pdf`.
fn kek(value: &str) -> Option<String> {
    let parts: Vec<&str> = value.split('-').collect();
    let [year, month, number] = parts.as_slice() else { return None };
    if parts.iter().any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let (full, two) = match year.len() {
        4 => ((*year).to_owned(), year.get(2..)?),
        2 => (format!("19{year}"), *year),
        _ => return None,
    };
    Some(format!("https://lib-extopc.kek.jp/preprints/PDF/{full}/{two}{month}/{two}{month}{number}.pdf"))
}

/// The paper itself where it is free, otherwise the publisher, otherwise its record.
fn best_link(id: &str, meta: &Value) -> String {
    if let Some(number) = identifier(&meta["arxiv_eprints"][0]["value"]) {
        return format!("https://arxiv.org/pdf/{number}");
    }
    let scans = list(&meta["external_system_identifiers"]);
    let scan = scans.iter().find(|known| known["schema"] == "KEKSCAN");
    if let Some(link) = scan.and_then(|scan| kek(ui::text(scan, "value"))) {
        return link;
    }
    match identifier(&meta["dois"][0]["value"]) {
        Some(doi) => format!("https://doi.org/{doi}"),
        None => format!("{SITE}/{id}"),
    }
}

/// What the screens need of a record. A paper can have thousands of authors.
fn paper(hit: &Value) -> Option<Value> {
    let id = hit["id"].as_str().map(str::to_owned).or_else(|| hit["id"].as_u64().map(|id| id.to_string()))?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let meta = &hit["metadata"];
    let title = shared::plain(&meta["titles"][0]["title"]);
    let collaborations: Vec<String> =
        list(&meta["collaborations"]).iter().take(20).map(|c| ui::clean_line(ui::text(c, "value"), 100)).collect();
    let collaborations = collaborations.join(", ");
    let authors = list(&meta["authors"]);
    let keywords: Vec<String> =
        list(&meta["keywords"]).iter().take(40).map(|k| ui::clean_line(ui::text(k, "value"), 120)).collect();
    let year = ui::text(meta, "earliest_date").get(..4).unwrap_or_default();
    Some(json!({
        "id": id,
        "title": if title.is_empty() { "Untitled".to_owned() } else { title },
        "people": people(authors, &collaborations, 3),
        "authors": people(authors, "", 12),
        "collaboration": collaborations,
        "year": year,
        "cited": meta["citation_count"].as_u64(),
        "arxiv": identifier(&meta["arxiv_eprints"][0]["value"]),
        "doi": identifier(&meta["dois"][0]["value"]),
        "journal": ui::clean_line(ui::text(&meta["publication_info"][0], "journal_title"), 200),
        "publisher": ui::clean_line(ui::text(&meta["imprints"][0], "publisher"), 200),
        "book": meta["document_type"][0] == "book",
        "pages": meta["number_of_pages"].as_u64(),
        "keywords": keywords,
        "abstract": ui::bounded(ui::text(&meta["abstracts"][0], "value"), 40_000),
        "link": best_link(&id, meta),
    }))
}

async fn load(query: &str, sort: &str, page: u64, size: u64, fresh: bool) -> Result<Arc<Value>, String> {
    let (page, size) = (page.to_string(), size.to_string());
    let url =
        shared::address(API, &[("fields", FIELDS), ("size", &size), ("sort", sort), ("page", &page), ("q", query)]);
    shared::cached(&url, fresh, async {
        // Lists of citations can take a while; pages with large collaborations are several megabytes.
        let reply = web::Request::get(url.as_str()).timeout(60).limit(24 * 1024 * 1024).send().await?;
        if reply.status == 400 {
            let said = reply.json().map(|body| ui::clean_line(ui::text(&body, "message"), 300)).unwrap_or_default();
            return Err(if said.is_empty() { "INSPIRE did not understand this search".into() } else { said });
        }
        let data = shared::accepted("INSPIRE", reply)?.json()?;
        if !data["hits"]["hits"].is_array() {
            return Err("The search answer has changed its format".into());
        }
        let papers: Vec<Value> = list(&data["hits"]["hits"]).iter().filter_map(paper).collect();
        for paper in &papers {
            shared::remember(&format!("paper:{}", ui::text(paper, "id")), paper.clone());
        }
        Ok(json!({"total": data["hits"]["total"].as_u64().unwrap_or(papers.len() as u64), "papers": papers}))
    })
    .await
}

fn paper_actions(view: &mut ui::View, paper: &Value) -> Vec<String> {
    let (id, link) = (ui::text(paper, "id"), ui::text(paper, "link"));
    vec![
        view.action("Open in Browser", "open", link),
        view.action("Copy BibTeX to Clipboard", "bibtex", id),
        view.action("Add BibTeX to Clipboard", "add-bibtex", id),
        view.action("Copy URL to Clipboard", "copy", link),
    ]
}

async fn results(state: &mut Value, screen: &Value, fresh: bool) -> Value {
    let query = shared::query(screen);
    let mut view = ui::View::default();
    if query.is_empty() {
        let text = "Type a title, an author, or a query such as: a witten and t string";
        return shared::notice(state, view, TITLE, Message { heading: "Search papers", text }, &[]);
    }
    let sort = order(ui::text(screen, "sort"));
    let page = screen["page"].as_u64().unwrap_or(1).max(1);
    let title = match ui::text(screen, "label") {
        "" => TITLE,
        label => label,
    };
    let site = shared::address(SITE, &[("q", query), ("sort", sort)]);
    let data = match load(query, sort, page, SIZE, fresh).await {
        Ok(data) => data,
        Err(reason) => {
            return shared::failed(state, title, "Could not load the papers", &reason, Some(("Search on INSPIRE", &site)));
        }
    };
    let total = data["total"].as_u64().unwrap_or_default();
    let mut general = vec![];
    if page * SIZE < total.min(REACH - SIZE) {
        general.push(view.action("Next Page", "set", json!({"page": page + 1})));
    }
    if page > 1 {
        general.push(view.action("Previous Page", "set", json!({"page": page - 1})));
    }
    general.push(view.action("Search on INSPIRE", "open", site));
    general.push(view.action("Refresh", "refresh", Value::Null));
    let papers = list(&data["papers"]);
    if papers.is_empty() {
        let message = Message { heading: "No papers found", text: "Try other words." };
        return shared::notice(state, view, title, message, &general);
    }
    let rows = papers
        .iter()
        .enumerate()
        .map(|(index, paper)| {
            let id = ui::text(paper, "id");
            let name = ui::text(paper, "title");
            let related = |field: &str, label: &str| {
                json!({"q": format!("{field}:recid:{id}"), "page": 1, "sort": sort,
                       "label": format!("{label} “{}”", shared::short(name, 60))})
            };
            let mut actions = vec![view.action("View Details", "push", json!({"paper": id}))];
            actions.extend(paper_actions(&mut view, paper));
            actions.push(view.action("Show Citations", "push", related("refersto", "Papers that cite")));
            actions.push(view.action("Show References", "push", related("citedby", "References of")));
            let number = (page - 1) * SIZE + index as u64 + 1;
            let cited = paper["cited"].as_u64().map(|n| format!("cited {}", shared::thousands(n))).unwrap_or_default();
            let people = shared::short(ui::text(paper, "people"), 45);
            let facts = [cited, ui::text(paper, "year").to_owned()];
            shared::row(id, &format!("{number}. {name}"), &people, "", &facts, &actions)
        })
        .collect();
    let choose = view.callback("sort", Value::Null);
    let options: Vec<(String, String)> = ORDERS
        .iter()
        .map(|(value, name)| ((*value).to_owned(), format!("{name} of {}", shared::thousands(total))))
        .collect();
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Search INSPIRE HEP",
            "searchBarAccessory": shared::dropdown(&choose, "Sort by", sort, &options),
            "actionIds": general,
        }),
        rows,
    );
    shared::finish(state, view, title, root)
}

async fn find(id: &str, fresh: bool) -> Result<Value, String> {
    // The papers of a list that was just loaded are still at hand.
    if let Some(known) = shared::recall(&format!("paper:{id}")).filter(|_| !fresh) {
        return Ok((*known).clone());
    }
    let data = load(&format!("recid:{id}"), "mostrecent", 1, 1, fresh).await?;
    data["papers"].get(0).cloned().ok_or_else(|| "INSPIRE no longer has this paper".into())
}

async fn details(state: &mut Value, id: &str, fresh: bool) -> Value {
    let paper = match find(id, fresh).await {
        Ok(paper) => paper,
        Err(reason) => {
            let site = format!("{SITE}/{id}");
            return shared::failed(state, TITLE, "Could not load the paper", &reason, Some(("Open on INSPIRE", &site)));
        }
    };
    let get = |key: &str| ui::text(&paper, key);
    let mut view = ui::View::default();
    let mut actions = paper_actions(&mut view, &paper);
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let heading = if paper["book"] == true { "Book description" } else { "Abstract" };
    let summary = html::prose(get("abstract"));
    let summary = if summary.is_empty() { "Not available.".to_owned() } else { summary };
    let markdown = format!("# {}\n\n## {heading}\n\n{summary}", ui::escape_markdown(get("title")));
    let doi = paper["doi"].as_str().map(|doi| format!("https://doi.org/{doi}"));
    let mut facts = vec![];
    for (title, text, target) in [
        ("Authors", get("authors"), None),
        ("Collaboration", get("collaboration"), None),
        ("Year", get("year"), None),
        ("arXiv", get("arxiv"), paper["arxiv"].as_str().map(|number| format!("https://arxiv.org/abs/{number}"))),
        ("Journal", get("journal"), doi.clone()),
        ("Publisher", get("publisher"), doi.clone()),
        ("DOI", get("doi"), doi),
    ] {
        if !text.is_empty() {
            facts.push(shared::link("Detail", title, text, target.as_deref().unwrap_or_default()));
        }
    }
    for (title, key) in [("Pages", "pages"), ("Citations", "cited")] {
        if let Some(number) = paper[key].as_u64() {
            facts.push(shared::fact("Detail", title, &shared::thousands(number)));
        }
    }
    let keywords: Vec<Value> = list(&paper["keywords"])
        .iter()
        .map(|word| ui::node("Detail.Metadata.TagList.Item", json!({"text": word}), vec![]))
        .collect();
    if !keywords.is_empty() {
        facts.push(ui::node("Detail.Metadata.TagList", json!({"title": "Keywords"}), keywords));
    }
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
    shared::finish(state, view, &shared::short(get("title"), 80), root)
}

async fn bibtex(id: &str) -> Result<String, String> {
    let reply = web::Request::get(format!("{API}/{id}?format=bibtex")).timeout(20).send().await?;
    let text = shared::accepted("INSPIRE", reply)?.text();
    let text = text.trim();
    if text.starts_with('@') { Ok(text.to_owned()) } else { Err("INSPIRE has no BibTeX entry for this paper".into()) }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let sort = order(ui::text(&payload["preferences"], "sort"));
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": "", "page": 1, "sort": sort})).await? {
        Step::Show { fresh } => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, data) => {
            let id = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "sort" => {
                    let wanted = order(ui::text(&payload["formValues"], "value"));
                    shared::change_top(state, &json!({"sort": wanted, "page": 1}));
                    false
                }
                "bibtex" => return ui::copy_text(ctx, &bibtex(id).await?, "Copied to the clipboard").await,
                _ => {
                    let entry = bibtex(id).await?;
                    let before = shared::clipboard(ctx).await?;
                    let both = if before.trim().is_empty() { entry } else { format!("{}\n\n{entry}", before.trim_end()) };
                    return ui::copy_text(ctx, &both, "Added to the clipboard").await;
                }
            }
        }
    };
    let screen = shared::top(state);
    if let Some(id) = screen["paper"].as_str() {
        return Ok(details(state, id, fresh).await);
    }
    if op == shared::SEARCH {
        tokio::time::sleep(shared::TYPING_PAUSE).await;
    }
    Ok(results(state, &screen, fresh).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_abbreviated_and_long_lists_cut() {
        assert_eq!(abbreviated("Aad, Georges"), "G. Aad");
        assert_eq!(abbreviated("Åkesson, Ötzi, Jr."), "Ö. Åkesson");
        assert_eq!(abbreviated("Plato"), "Plato");
        assert_eq!(abbreviated("X, "), "X,");
        let authors: Vec<Value> = (0..2932).map(|n| json!({"full_name": format!("N{n}, Ж")})).collect();
        assert_eq!(people(&authors, "ATLAS", 2), "Ж. N0, Ж. N1 and 2,930 more");
        assert_eq!(people(&authors[..2], "ATLAS", 2), "Ж. N0, Ж. N1");
        assert_eq!(people(&[], "ATLAS", 2), "ATLAS");
    }

    #[test]
    fn the_free_paper_is_opened_first() {
        let doi = json!([{"value": "10.1016/j.x"}]);
        let scan = json!([{"schema": "CDS", "value": "1"}, {"schema": "KEKSCAN", "value": "87-12-345"}]);
        let link = |meta: Value| best_link("7", &meta);
        assert_eq!(link(json!({"arxiv_eprints": [{"value": "1207.7214"}], "dois": doi})), "https://arxiv.org/pdf/1207.7214");
        assert_eq!(link(json!({"arxiv_eprints": [{"value": "hep-th/9711200"}]})), "https://arxiv.org/pdf/hep-th/9711200");
        assert_eq!(
            link(json!({"external_system_identifiers": scan, "dois": doi})),
            "https://lib-extopc.kek.jp/preprints/PDF/1987/8712/8712345.pdf"
        );
        assert_eq!(link(json!({"dois": doi})), "https://doi.org/10.1016/j.x");
        assert_eq!(link(json!({"dois": [{"value": "10/../x y"}]})), "https://inspirehep.net/literature/7");
        assert_eq!(kek("1998-01-002").as_deref(), Some("https://lib-extopc.kek.jp/preprints/PDF/1998/9801/9801002.pdf"));
        for bad in ["", "87", "87-12", "ж7-12-1", "87-12-3-4", "87-1/2-3"] {
            assert_eq!(kek(bad), None, "{bad}");
        }
    }

    #[test]
    fn incomplete_records_are_shown_and_bad_ids_dropped() {
        let found = paper(&json!({"id": "12", "metadata": {"earliest_date": "ж"}})).unwrap();
        assert_eq!((ui::text(&found, "title"), ui::text(&found, "year")), ("Untitled", ""));
        assert!(paper(&json!({"id": 12})).is_some());
        for bad in [json!({}), json!({"id": "../1"}), json!({"id": ""}), json!(null)] {
            assert!(paper(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn unknown_orders_fall_back() {
        assert_eq!((order("mostcited"), order("x"), order("")), ("mostcited", "mostrecent", "mostrecent"));
    }
}
