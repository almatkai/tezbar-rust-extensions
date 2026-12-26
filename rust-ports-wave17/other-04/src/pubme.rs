//! PubMe: search PubMed, read abstracts, keep favourites and a short history.
//!
//! Lists and texts come from NCBI's E-utilities. The original read the abstract from the web page
//! of an article, which now answers programs with a check page, so the official text is used.
//! Only the list of trending articles exists nowhere but on the web page.
use crate::{
    kit::{self, After, App, Fact, Fault, Row, View},
    markup::{self, Piece},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://pubmed.ncbi.nlm.nih.gov/";
const API: &str = "https://eutils.ncbi.nlm.nih.gov/entrez/eutils/";
const STORE: &str = "library";
/// Results a search may bring together, whatever the settings say. The app draws 100 at a time.
const MOST: usize = 1000;
const PAGE: usize = 100;
const FAVOURITES: usize = 500;

const SORTS: [(&str, &str); 4] = [("relevance", "Relevance"), ("author", "Author"), ("pub date", "Publication date"), ("most recent", "Most recent")];

fn sort_of(raw: &str) -> &'static str {
    SORTS.iter().map(|(id, _)| *id).find(|id| *id == raw).unwrap_or(SORTS[0].0)
}

fn number(payload: &Value, name: &str, otherwise: usize) -> usize {
    kit::setting(payload, name).and_then(|raw| raw.parse().ok()).unwrap_or(otherwise)
}

/// The key as part of an address; NCBI accepts it nowhere else. "0" stands for no key.
fn key(payload: &Value) -> String {
    kit::key(payload, "apikey").filter(|key| *key != "0").map(|key| format!("&api_key={}", sdk::encode_component(key))).unwrap_or_default()
}

fn failure(status: u16) -> Fault {
    if status == 400 {
        return Fault { status, ..Fault::setup("PubMed Refused the Request", "Check the NIH API key in the extension settings. Enter 0 to search without one.") };
    }
    kit::refused(status, "PubMed")
}

async fn ask(tool: &str, query: &str, payload: &Value) -> Result<web::Reply, Fault> {
    let reply = web::Request::get(format!("{API}{tool}?db=pubmed&{query}{}", key(payload))).timeout(20).send().await?;
    if reply.ok() { Ok(reply) } else { Err(failure(reply.status)) }
}

fn is_pmid(text: &str) -> bool {
    (1..=10).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// The ids for a search, and how many PubMed knows.
async fn search(term: &str, sort: &str, payload: &Value) -> Result<(Vec<String>, u64), Fault> {
    let most = number(payload, "retmax", 20).clamp(1, MOST);
    let query = format!("retmode=json&retmax={most}&sort={}&term={}", sdk::encode_component(sort), sdk::encode_component(term));
    let answer = ask("esearch.fcgi", &query, payload).await?.json().map_err(|_| kit::unreadable("PubMed"))?;
    let found = &answer["esearchresult"];
    let ids = found["idlist"].as_array().ok_or_else(|| kit::unreadable("PubMed"))?;
    let ids: Vec<String> = ids.iter().filter_map(Value::as_str).filter(|id| is_pmid(id)).take(most).map(str::to_owned).collect();
    let count = kit::text(found, "count").parse().unwrap_or(ids.len() as u64);
    Ok((ids, count))
}

/// Titles come with their markup written as entities.
fn title(raw: &str) -> String {
    markup::plain(&markup::decode(raw))
}

fn article(id: &str, found: &Value) -> Option<Value> {
    let found = found.as_object().filter(|found| !found.contains_key("error"))?;
    let word = |name: &str| found.get(name).map(kit::show).unwrap_or_default();
    let listed = |kind: &str| kit::array(found.get("articleids").unwrap_or(&Value::Null)).iter().find(|one| one["idtype"] == kind).map(|one| kit::show(&one["value"])).unwrap_or_default();
    let authors: Vec<String> = kit::array(found.get("authors").unwrap_or(&Value::Null)).iter().take(100).map(|one| kit::show(&one["name"])).collect();
    Some(json!({
        "pmid": id, "title": title(&word("title")), "authors": authors, "published": word("pubdate"), "online": word("epubdate"),
        "doi": listed("doi"), "pmc": listed("pmc"), "journal": title(&word("fulljournalname")), "volume": word("volume"), "issue": word("issue"), "pages": word("pages"),
    }))
}

/// The summaries of some articles in the order asked for.
async fn summaries(ids: &[String], payload: &Value) -> Result<Vec<Value>, Fault> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let answer = ask("esummary.fcgi", &format!("retmode=json&version=2.0&id={}", ids.join(",")), payload).await?.json().map_err(|_| kit::unreadable("PubMed"))?;
    let found = answer["result"].as_object().ok_or_else(|| kit::unreadable("PubMed"))?;
    Ok(ids.iter().filter_map(|id| article(id, found.get(id)?)).collect())
}

/// The ids on the page of trending articles.
fn trending_ids(html: &str) -> Vec<String> {
    let mut ids: Vec<String> = vec![];
    let mut inside = false;
    for piece in markup::pieces(html) {
        match piece {
            Piece::Open(_, raw) => inside = markup::attribute(raw, "class").is_some_and(|class| class.split_whitespace().any(|name| name == "docsum-pmid")),
            Piece::Text(text) if inside && is_pmid(text.trim()) => {
                let id = text.trim().to_owned();
                if !ids.contains(&id) {
                    ids.push(id);
                }
                inside = false;
            }
            _ => {}
        }
    }
    ids.truncate(PAGE);
    ids
}

async fn trending(payload: &Value) -> Result<Vec<Value>, Fault> {
    let reply = web::Request::get(format!("{SITE}trending/")).follow().timeout(20).send().await?;
    if !reply.ok() {
        return Err(failure(reply.status));
    }
    let ids = trending_ids(&reply.text());
    if ids.is_empty() {
        return Err(kit::unreadable("PubMed"));
    }
    summaries(&ids, payload).await
}

/// Abstract, copyright, conflict of interest and affiliations from the official XML.
fn read_text(xml: &str) -> Value {
    let (mut summary, mut other, mut rights, mut interest) = (String::new(), String::new(), String::new(), String::new());
    let mut places: Vec<String> = vec![];
    let mut translated = false;
    // The element whose words are collected, with the words so far.
    let mut open: Option<(&str, String)> = None;
    for piece in markup::pieces(xml) {
        match piece {
            Piece::Open("OtherAbstract", _) => translated = true,
            Piece::Close("OtherAbstract") => translated = false,
            Piece::Open(name @ ("AbstractText" | "CopyrightInformation" | "CoiStatement" | "Affiliation"), raw) => {
                let label = markup::attribute(raw, "Label").filter(|label| label != "UNLABELLED").map(|label| format!("**{}:** ", ui::escape_markdown(&ui::clean_line(&label, 200))));
                open = Some((name, label.unwrap_or_default()));
            }
            Piece::Text(text) => {
                if let Some((_, words)) = &mut open {
                    words.push_str(&ui::escape_markdown(&markup::decode(text)));
                }
            }
            Piece::Close(name) if open.as_ref().is_some_and(|(now, _)| *now == name) => {
                let words = open.take().map(|(_, words)| words.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
                match name {
                    "AbstractText" => {
                        let target = if translated { &mut other } else { &mut summary };
                        target.push_str(&words);
                        target.push_str("\n\n");
                    }
                    "CopyrightInformation" if !translated => rights = words,
                    "CoiStatement" => interest = words,
                    "Affiliation" if places.len() < 200 && !places.contains(&words) => places.push(words),
                    _ => {}
                }
            }
            // What follows describes other articles.
            Piece::Close("MedlineCitation") => break,
            _ => {}
        }
    }
    json!({"summary": if summary.trim().is_empty() { other } else { summary }, "rights": rights, "interest": interest, "places": places})
}

fn page_of(article: &Value) -> String {
    format!("{SITE}{}/", kit::text(article, "pmid"))
}

/// The page of the publisher behind a DOI.
fn publisher(article: &Value) -> Option<String> {
    let doi = kit::text(article, "doi");
    (!doi.is_empty()).then(|| format!("https://doi.org/{}", sdk::encode_component(doi).replace("%2F", "/")))
}

fn issue(article: &Value) -> String {
    let word = |name: &str| kit::text(article, name);
    if word("volume").is_empty() && word("pages").is_empty() {
        return "Online ahead of print".into();
    }
    let issue = if word("issue").is_empty() { String::new() } else { format!("({})", word("issue")) };
    let pages = if word("pages").is_empty() { String::new() } else { format!(":{}", word("pages")) };
    format!("{}{issue}{pages}", word("volume"))
}

struct Pubmed;

impl Pubmed {
    fn copies(view: &mut View, article: &Value, actions: &mut Vec<String>) {
        if let Some(url) = publisher(article) {
            actions.push(kit::open(view, "Open Publisher's Page", &url));
            actions.push(kit::copy(view, "Copy DOI", kit::text(article, "doi"), "DOI copied"));
        }
        actions.push(kit::copy(view, "Copy PMID", kit::text(article, "pmid"), "PMID copied"));
        actions.push(kit::copy(view, "Copy URL", &page_of(article), "URL copied"));
    }

    fn row(view: &mut View, group: &str, article: &Value, search: Option<&str>) -> Value {
        let pmid = kit::text(article, "pmid");
        let mut actions = vec![view.action("Read Abstract", "push", json!({"kind": "article", "article": article})), kit::open(view, "Open Article in Browser", &page_of(article))];
        if let Some(url) = search {
            actions.push(kit::open(view, "Open Search in Browser", url));
        }
        if group == "favourites" {
            actions.push(view.action("Remove from Favourites", "unstar", json!(pmid)));
        }
        Self::copies(view, article, &mut actions);
        if search.is_none() {
            actions.push(view.action("Reload Trending Articles", "reload", Value::Null));
        }
        match group {
            "history" => actions.push(kit::danger(view, "Clear All History", "clear-history", Value::Null)),
            "favourites" => actions.push(kit::danger(view, "Clear All Favourites", "clear-favourites", Value::Null)),
            _ => {}
        }
        let authors = kit::array(&article["authors"]);
        let first = authors.first().map(kit::show).unwrap_or_default();
        let first = if authors.len() > 1 { format!("{first} et al.") } else { first };
        let date = [kit::text(article, "online"), kit::text(article, "published")].into_iter().find(|date| !date.is_empty()).unwrap_or_default();
        let mark = |name: &str, label: &str| if kit::text(article, name).is_empty() { String::new() } else { label.to_owned() };
        let icon = match group {
            "favourites" => kit::icon("star", "yellow"),
            "history" => kit::icon("clock", "blue"),
            _ => kit::icon("document", "blue"),
        };
        Row { id: &format!("{group}-{pmid}"), title: kit::text(article, "title"), icon, extras: vec![first, mark("pmc", "PMC"), mark("doi", "DOI"), date.into()], actions, ..Row::default() }.build()
    }
}

impl App for Pubmed {
    fn home(&self, _: &str, payload: &Value) -> Value {
        json!({"kind": "home", "search": "remote", "query": ui::clean_line(kit::text(payload, "searchText"), 300)})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "article" {
            let pmid = kit::text(&screen["article"], "pmid").to_owned();
            let reply = ask("efetch.fcgi", &format!("retmode=xml&id={pmid}"), payload).await?;
            let xml = reply.text();
            if !xml.contains("<PubmedArticle") && !xml.contains("<PubmedBookArticle") {
                return Err(kit::unreadable("PubMed"));
            }
            screen["text"] = read_text(&xml);
            let most = number(payload, "historyItemsNumber", 3).min(25);
            if most > 0 {
                let opened = screen["article"].clone();
                let add = move |old: Value| {
                    let others = kit::array(&old).iter().filter(|one| one["pmid"] != opened["pmid"]).take(most - 1).cloned();
                    std::iter::once(opened.clone()).chain(others).collect()
                };
                kit::change(ctx, STORE, "history", add).await?;
            }
            let store = sdk::read_store(ctx, STORE).await?;
            screen["starred"] = json!(kit::array(&store["favourites"]).iter().any(|one| one["pmid"] == pmid));
            return Ok(());
        }
        let query = kit::text(screen, "query").trim().to_owned();
        if screen["appending"] == true {
            let ids: Vec<String> = kit::array(&screen["ids"]).iter().map(kit::show).collect();
            let from = screen["asked"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0).min(ids.len());
            let until = ids.len().min(from + PAGE);
            let mut next = summaries(&ids[from..until], payload).await?;
            if let Some(found) = screen["found"].as_array_mut() {
                found.append(&mut next);
            }
            screen["asked"] = json!(until);
            screen["more"] = json!(until < ids.len());
            return Ok(());
        }
        let store = sdk::read_store(ctx, STORE).await?;
        let sort = sort_of(kit::text(&store, "sort"));
        screen["sort"] = json!(sort);
        screen["more"] = json!(false);
        if !query.is_empty() {
            let (ids, count) = search(&query, sort, payload).await?;
            let first = ids.len().min(PAGE);
            screen["found"] = json!(summaries(&ids[..first], payload).await?);
            screen["count"] = json!(count);
            screen["asked"] = json!(first);
            screen["more"] = json!(first < ids.len());
            screen["ids"] = json!(ids);
            return Ok(());
        }
        let most = number(payload, "historyItemsNumber", 3).min(25);
        screen["history"] = kit::array(&store["history"]).iter().take(most).cloned().collect();
        screen["favourites"] = json!(kit::array(&store["favourites"]));
        screen["trouble"] = Value::Null;
        let now = chrono::Utc::now().timestamp_millis();
        let every = kit::setting(payload, "refreshInterval").and_then(|raw| raw.parse::<i64>().ok()).unwrap_or(86_400_000);
        let old = &store["trending"];
        let fresh = old["at"].as_i64().is_some_and(|at| at <= now && now.saturating_sub(at) < every);
        if fresh && screen["reload"] != true {
            screen["trending"] = json!(kit::array(&old["articles"]));
            return Ok(());
        }
        screen["reload"] = json!(false);
        match trending(payload).await {
            Ok(articles) => {
                screen["trending"] = json!(articles);
                let saved = json!({"at": now, "articles": articles});
                kit::change(ctx, STORE, "trending", move |_| saved).await?;
            }
            // History and favourites work without the network.
            Err(fault) => {
                screen["trending"] = json!(kit::array(&old["articles"]));
                screen["trouble"] = json!(fault.message);
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "article" {
            let (article, text) = (&screen["article"], &screen["text"]);
            let mut page = format!("# {}\n\n", kit::md(&article["title"]));
            let summary = kit::text(text, "summary").trim();
            page.push_str(if summary.is_empty() { "PubMed has no abstract of this article." } else { summary });
            for (headline, name) in [("Copyright", "rights"), ("Conflict of Interest", "interest")] {
                let words = kit::text(text, name);
                if !words.is_empty() {
                    page.push_str(&format!("\n\n## {headline}\n\n{words}"));
                }
            }
            let places: Vec<&str> = kit::array(&text["places"]).iter().filter_map(Value::as_str).collect();
            if !places.is_empty() {
                page.push_str(&format!("\n\n## Affiliations\n\n- {}", places.join("\n- ")));
            }
            let word = |name: &str| kit::text(article, name).to_owned();
            let facts = vec![
                Fact::Tags("Authors", kit::array(&article["authors"]).iter().map(kit::show).collect()),
                Fact::Label("Journal", word("journal")),
                Fact::Label("Published", word("published")),
                Fact::Label("Published Online", word("online")),
                Fact::Label("Volume, Issue and Pages", issue(article)),
                Fact::Link("PMID", word("pmid"), page_of(article)),
                Fact::Label("PMC", word("pmc")),
                Fact::Link("DOI", word("doi"), publisher(article).unwrap_or_default()),
            ];
            let star = if screen["starred"] == true { view.action("Remove from Favourites", "unstar", article["pmid"].clone()) } else { view.action("Add to Favourites", "star", Value::Null) };
            let mut actions = vec![kit::open(view, "Open Article in Browser", &page_of(article)), star];
            Self::copies(view, article, &mut actions);
            return ("Abstract".into(), kit::detail(&page, facts, actions));
        }
        let query = kit::text(screen, "query").trim();
        let more = screen["more"] == true;
        let props = kit::props(screen, "Search PubMed", more);
        if !query.is_empty() {
            let url = format!("{SITE}?term={}&sort={}", sdk::encode_component(query), sdk::encode_component(match kit::text(screen, "sort") { "pub date" => "pubdate", "most recent" => "date", "author" => "fauth", _ => "relevance" }));
            let rows: Vec<Value> = kit::array(&screen["found"]).iter().map(|article| Self::row(view, "results", article, Some(&url))).collect();
            if rows.is_empty() {
                let actions = [kit::open(view, "Open Search in Browser", &url)];
                return ("PubMe".into(), kit::list(vec![kit::nothing("No Articles Found", "PubMed has nothing for this search.", &actions)], props));
            }
            let count = screen["count"].as_u64().unwrap_or(0);
            let mut section = ui::section("Results", rows);
            section["props"]["subtitle"] = json!(format!("{} of {count} articles", kit::array(&screen["ids"]).len()));
            return ("PubMe".into(), kit::list(vec![section], props));
        }
        let mut children = vec![];
        for (headline, group) in [("History", "history"), ("Favourites", "favourites"), ("Trending Articles", "trending")] {
            let rows: Vec<Value> = kit::array(&screen[group]).iter().map(|article| Self::row(view, group, article, None)).collect();
            if !rows.is_empty() {
                children.push(ui::section(headline, rows));
            }
        }
        let trouble = kit::text(screen, "trouble");
        if children.is_empty() {
            let again = view.action("Reload Trending Articles", "reload", Value::Null);
            children.push(kit::nothing("Trending Articles Not Available", if trouble.is_empty() { "Type something to search PubMed." } else { trouble }, &[again]));
        } else if !trouble.is_empty() {
            let again = view.action("Reload Trending Articles", "reload", Value::Null);
            children.push(Row { id: "trouble", title: "Trending articles could not be loaded", subtitle: trouble, icon: kit::icon("warning", "red"), actions: vec![again], ..Row::default() }.build());
        }
        ("PubMe".into(), kit::list(children, props))
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        (screen["kind"] == "home").then(|| view.dropdown("Sort by", sort_of(kit::text(screen, "sort")), "sort", SORTS.into_iter()))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "sort" => {
                let sort = sort_of(kit::text(&payload["formValues"], "value"));
                if screen["sort"] == sort {
                    return Ok(After::Redraw);
                }
                screen["sort"] = json!(sort);
                kit::change(ctx, STORE, "sort", move |_| json!(sort)).await?;
                Ok(After::Reload)
            }
            "reload" => {
                screen["reload"] = json!(true);
                Ok(After::Reload)
            }
            "star" => {
                let article = screen["article"].clone();
                let add = move |old: Value| {
                    let others = kit::array(&old).iter().filter(|one| one["pmid"] != article["pmid"]).take(FAVOURITES - 1).cloned();
                    std::iter::once(article.clone()).chain(others).collect()
                };
                kit::change(ctx, STORE, "favourites", add).await?;
                screen["starred"] = json!(true);
                Ok(After::Said("Added to favourites".into()))
            }
            "unstar" => {
                let left = kit::change(ctx, STORE, "favourites", move |old| kit::array(&old).iter().filter(|one| one["pmid"] != data).cloned().collect()).await?;
                screen["favourites"] = left;
                screen["starred"] = json!(false);
                Ok(After::Said("Removed from favourites".into()))
            }
            "clear-history" | "clear-favourites" => {
                let (entry, name) = if verb == "clear-history" { ("history", "history") } else { ("favourites", "favourites") };
                let count = kit::array(&sdk::read_store(ctx, STORE).await?[entry]).len();
                let message = format!("All {count} articles are removed from your {name}. This cannot be undone.");
                if !kit::confirm(ctx, &format!("Clear the {name}?"), &message, "Clear").await? {
                    return Ok(After::Stay);
                }
                kit::change(ctx, STORE, entry, |_| json!([])).await?;
                screen[entry] = json!([]);
                Ok(After::Said(format!("Cleared the {name}")))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Pubmed, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_becomes_an_article() {
        let found = json!({"title": "Effects of &lt;i&gt;E. coli&lt;/i&gt; at p &lt; 0.05", "authors": [{"name": "Ann A"}, {"name": "Bo B"}], "pubdate": "2026 Dec", "articleids": [{"idtype": "doi", "value": "10.1/a(b)c"}, {"idtype": "pubmed", "value": "1"}]});
        let article = article("1", &found).unwrap();
        assert_eq!((kit::text(&article, "title"), kit::text(&article, "doi"), kit::text(&article, "pmc")), ("Effects of E. coli at p < 0.05", "10.1/a(b)c", ""));
        assert!(publisher(&article).unwrap().starts_with("https://doi.org/10.1/a"));
        assert_eq!(super::article("1", &json!({"error": "cannot get document summary"})), None);
        assert_eq!(super::article("1", &Value::Null), None);
    }

    #[test]
    fn the_trending_page_gives_its_ids_once() {
        let html = r#"<span class="docsum-pmid">41000001</span><span>5</span><span class="x docsum-pmid"> 41000002 </span><span class="docsum-pmid">41000001</span><span class="docsum-pmid">no</span>"#;
        assert_eq!(trending_ids(html), ["41000001", "41000002"]);
        assert!(trending_ids("<html>check</html>").is_empty());
    }

    #[test]
    fn the_text_is_read_in_its_parts() {
        let xml = r#"<PubmedArticle><MedlineCitation><Abstract><AbstractText Label="BACKGROUND">The <i>first</i> &lt;5%.</AbstractText><AbstractText Label="UNLABELLED">Second.</AbstractText><CopyrightInformation>© 2026</CopyrightInformation></Abstract><Affiliation>One Lab.</Affiliation><Affiliation>One Lab.</Affiliation><CoiStatement>None.</CoiStatement><OtherAbstract Language="spa"><AbstractText>Hola</AbstractText></OtherAbstract></MedlineCitation><PubmedData><Affiliation>No</Affiliation></PubmedData></PubmedArticle>"#;
        let text = read_text(xml);
        assert_eq!(kit::text(&text, "summary"), "**BACKGROUND:** The first \\<5%\\.\n\nSecond\\.\n\n");
        assert_eq!((kit::text(&text, "rights"), kit::text(&text, "interest"), &text["places"]), ("© 2026", "None\\.", &json!(["One Lab\\."])));
        assert_eq!(kit::text(&read_text("<OtherAbstract><AbstractText>Hola</AbstractText></OtherAbstract>"), "summary"), "Hola\n\n");
        assert_eq!(kit::text(&read_text("<AbstractText>cut off"), "summary"), "");
    }

    #[test]
    fn issues_are_written_like_in_references() {
        assert_eq!(issue(&json!({"volume": "12", "issue": "3", "pages": "e1-e9"})), "12(3):e1-e9");
        assert_eq!(issue(&json!({"volume": "12"})), "12");
        assert_eq!(issue(&json!({})), "Online ahead of print");
    }

    #[test]
    fn zero_means_no_key() {
        let with = |key: &str| super::key(&json!({"preferences": {"apikey": key}}));
        assert_eq!((with("0"), with(""), with("ab1")), (String::new(), String::new(), "&api_key=ab1".into()));
        assert_eq!(number(&json!({"preferences": {"retmax": "x"}}), "retmax", 20), 20);
    }
}
