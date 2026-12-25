//! Notion Researcher: papers from arXiv with references and explanations, and concepts, in Notion.
use crate::{
    kit::{self, Panel, Step, View},
    notion::{self, Table},
    task::{self, Fault, Phase, Run},
};
use chrono::{DateTime, Utc};
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const MODEL: &str = "gpt-6-luna";
const DATABASE: &str = "Research Papers";
/// What was made this recently counts as the result of the same wish.
const RECENT: i64 = 10;

// ---- arXiv ----

/// The ids of the papers whose arXiv addresses are in a text, each once.
fn paper_ids(text: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for (at, host) in text.match_indices("arxiv.org/") {
        let rest = &text[at + host.len()..];
        let Some(rest) = ["abs/", "pdf/", "html/"].iter().find_map(|kind| rest.strip_prefix(kind)) else { continue };
        let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || "./-".contains(c))).unwrap_or(rest.len());
        let id = rest[..end].trim_end_matches(['.', '/']).trim_end_matches(".pdf");
        let number = id.rsplit('/').next().unwrap_or_default();
        let fits = number.starts_with(|c: char| c.is_ascii_digit()) && number.len() >= 7 && id.len() <= 40 && id.matches('/').count() <= 1;
        if fits && !found.iter().any(|known| known == id) {
            found.push(id.to_owned());
        }
    }
    found.truncate(25);
    found
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    text.split_once(start)?.1.split_once(end).map(|(inner, _)| inner)
}

fn decoded(xml: &str) -> String {
    let text = xml.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#39;", "'").replace("&amp;", "&");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The papers in an answer of the arXiv API.
fn papers(feed: &str) -> Vec<Value> {
    let entries = feed.split("<entry>").skip(1).filter_map(|entry| {
        let part = |name: &str| between(entry, &format!("<{name}>"), &format!("</{name}>")).map(decoded).unwrap_or_default();
        let id = part("id");
        let id = id.split_once("arxiv.org/abs/")?.1;
        let all = |start: &str, end: &str| entry.split(start).skip(1).filter_map(|rest| Some(decoded(rest.split_once(end)?.0))).collect::<Vec<_>>();
        let topics: Vec<&str> = entry.split("<category term=\"").skip(1).filter_map(|rest| Some(rest.split_once('"')?.0)).collect();
        Some(json!({
            "url": format!("https://arxiv.org/pdf/{id}"),
            "title": part("title"),
            "summary": part("summary"),
            "date": part("published").chars().take(10).collect::<String>(),
            "authors": all("<name>", "</name>"),
            "journal": entry.split_once("<arxiv:journal_ref").and_then(|(_, rest)| between(rest, ">", "<")).map(decoded).unwrap_or_default(),
            "topics": topics.iter().map(|code| topic(code)).collect::<Vec<_>>(),
        }))
    });
    entries.filter(|paper| !ui::text(paper, "title").is_empty()).collect()
}

async fn lookup(ids: &[String]) -> Result<Vec<Value>, String> {
    let address = format!("https://export.arxiv.org/api/query?id_list={}&max_results={}", ids.join(","), ids.len());
    let reply = Request::get(address).follow().timeout(20).send().await?;
    if reply.status == 400 {
        return Err("arXiv does not know one of these addresses".into());
    }
    Ok(papers(&reply.success()?.text()))
}

/// The name of an arXiv category.
fn topic(code: &str) -> &str {
    const NAMES: &[(&str, &str)] = &[
        ("cs.AI", "Artificial Intelligence"), ("cs.AR", "Hardware Architecture"), ("cs.CC", "Computational Complexity"),
        ("cs.CE", "Computational Engineering, Finance, and Science"), ("cs.CG", "Computational Geometry"), ("cs.CL", "Computation and Language"),
        ("cs.CR", "Cryptography and Security"), ("cs.CV", "Computer Vision and Pattern Recognition"), ("cs.CY", "Computers and Society"),
        ("cs.DB", "Databases"), ("cs.DC", "Distributed, Parallel, and Cluster Computing"), ("cs.DL", "Digital Libraries"),
        ("cs.DM", "Discrete Mathematics"), ("cs.DS", "Data Structures and Algorithms"), ("cs.ET", "Emerging Technologies"),
        ("cs.FL", "Formal Languages and Automata Theory"), ("cs.GL", "General Literature"), ("cs.GR", "Graphics"),
        ("cs.GT", "Computer Science and Game Theory"), ("cs.HC", "Human-Computer Interaction"), ("cs.IR", "Information Retrieval"),
        ("cs.IT", "Information Theory"), ("cs.LG", "Machine Learning"), ("cs.LO", "Logic in Computer Science"), ("cs.MA", "Multiagent Systems"),
        ("cs.MM", "Multimedia"), ("cs.MS", "Mathematical Software"), ("cs.NA", "Numerical Analysis"), ("cs.NE", "Neural and Evolutionary Computing"),
        ("cs.NI", "Networking and Internet Architecture"), ("cs.OH", "Other Computer Science"), ("cs.OS", "Operating Systems"),
        ("cs.PF", "Performance"), ("cs.PL", "Programming Languages"), ("cs.RO", "Robotics"), ("cs.SC", "Symbolic Computation"),
        ("cs.SD", "Sound"), ("cs.SE", "Software Engineering"), ("cs.SI", "Social and Information Networks"), ("cs.SY", "Systems and Control"),
        ("econ.EM", "Econometrics"), ("econ.GN", "General Economics"), ("econ.TH", "Theoretical Economics"),
        ("eess.AS", "Audio and Speech Processing"), ("eess.IV", "Image and Video Processing"), ("eess.SP", "Signal Processing"), ("eess.SY", "Systems and Control"),
        ("math.AG", "Algebraic Geometry"), ("math.AP", "Analysis of PDEs"), ("math.CO", "Combinatorics"), ("math.DG", "Differential Geometry"),
        ("math.DS", "Dynamical Systems"), ("math.FA", "Functional Analysis"), ("math.GR", "Group Theory"), ("math.IT", "Information Theory"),
        ("math.LO", "Logic"), ("math.NA", "Numerical Analysis"), ("math.NT", "Number Theory"), ("math.OC", "Optimization and Control"),
        ("math.PR", "Probability"), ("math.RT", "Representation Theory"), ("math.ST", "Statistics Theory"),
        ("q-bio.BM", "Biomolecules"), ("q-bio.GN", "Genomics"), ("q-bio.MN", "Molecular Networks"), ("q-bio.NC", "Neurons and Cognition"),
        ("q-bio.PE", "Populations and Evolution"), ("q-bio.QM", "Quantitative Methods"),
        ("q-fin.CP", "Computational Finance"), ("q-fin.PM", "Portfolio Management"), ("q-fin.RM", "Risk Management"), ("q-fin.ST", "Statistical Finance"),
        ("quant-ph", "Quantum Physics"), ("gr-qc", "General Relativity and Quantum Cosmology"), ("hep-ph", "High Energy Physics - Phenomenology"),
        ("hep-th", "High Energy Physics - Theory"), ("math-ph", "Mathematical Physics"), ("physics.comp-ph", "Computational Physics"),
        ("stat.AP", "Applications"), ("stat.CO", "Computation"), ("stat.ME", "Methodology"), ("stat.ML", "Machine Learning"), ("stat.TH", "Statistics Theory"),
    ];
    NAMES.iter().find(|(known, _)| *known == code).map_or(code, |(_, name)| name)
}

// ---- What goes to Notion ----

/// Choices for a column with several values. Notion allows no commas in their names.
fn options(names: &Value) -> Value {
    let mut kept: Vec<String> = vec![];
    for name in kit::list(names).iter().filter_map(Value::as_str) {
        let name = ui::clean_line(&kit::line(name).replace(',', ""), 100);
        if !name.is_empty() && kept.len() < 100 && !kept.contains(&name) {
            kept.push(name);
        }
    }
    json!(kept.iter().map(|name| json!({"name": name})).collect::<Vec<_>>())
}

fn paper_page(paper: &Value) -> (Map<String, Value>, Vec<Value>) {
    let mut properties = Map::new();
    let date = ui::text(paper, "date");
    for (name, value) in [
        ("Tags", json!({"multi_select": []})),
        ("Category", json!({"multi_select": options(&paper["topics"])})),
        ("Authors", json!({"multi_select": options(&paper["authors"])})),
        ("Status", json!({"select": {"name": "Not read"}})),
        ("URL", json!({"url": paper["url"]})),
        ("Date", json!({"date": if date.is_empty() { Value::Null } else { json!({"start": date}) }})),
    ] {
        properties.insert(name.into(), value);
    }
    let authors: Vec<&str> = kit::list(&paper["authors"]).iter().filter_map(Value::as_str).collect();
    let children = vec![
        notion::heading("Abstract", "purple"),
        notion::block("paragraph", json!({"rich_text": notion::with_formulas(ui::text(paper, "summary"))})),
        notion::block("paragraph", json!({"rich_text": notion::bold(&authors.join(", "))})),
    ];
    (properties, children)
}

/// The page of a paper that is in the database already.
async fn find_paper(token: &str, table: &Table, paper: &Value) -> Result<Option<String>, String> {
    // The original saved the addresses arXiv gave at that time, which began with http.
    let secure = ui::text(paper, "url");
    let plain = secure.replacen("https:", "http:", 1);
    let filter = json!({"or": [{"property": "URL", "url": {"equals": secure}}, {"property": "URL", "url": {"equals": plain}}]});
    let found = table.query(token, json!({"filter": filter, "page_size": 1})).await?;
    Ok(found.first().and_then(|page| notion::id(ui::text(page, "id"))))
}

/// The papers this one refers to, the most cited first.
async fn references(paper: &Value) -> Result<Vec<Value>, String> {
    let address = format!("https://api.semanticscholar.org/graph/v1/paper/URL:{}/references?fields=title,url,citationCount,openAccessPdf&offset=0&limit=40", ui::text(paper, "url"));
    let mut waits = [2, 5, 10].into_iter();
    let reply = loop {
        let reply = Request::get(address.as_str()).timeout(30).send().await?;
        // Without a key the service is shared by everybody and often busy.
        match waits.next().filter(|_| reply.status == 429) {
            Some(seconds) => tokio::time::sleep(Duration::from_secs(seconds)).await,
            None => break reply,
        }
    };
    let mut cited: Vec<Value> = kit::list(&reply.success()?.json()?["data"]).iter().map(|entry| entry["citedPaper"].clone()).collect();
    cited.retain(|paper| !ui::text(paper, "title").is_empty() && paper["url"].is_string());
    cited.sort_by_key(|paper| std::cmp::Reverse(paper["citationCount"].as_i64().unwrap_or(0)));
    Ok(cited)
}

fn reference_blocks(cited: &[Value]) -> Vec<Value> {
    let mut blocks = vec![notion::heading("References", "green")];
    for paper in cited.iter().take(notion::BATCH - 1) {
        let open = ui::text(&paper["openAccessPdf"], "url");
        let mut text = notion::linked(ui::text(paper, "title"), if open.is_empty() { ui::text(paper, "url") } else { open });
        text.extend(notion::bold(&format!(" [{}]", paper["citationCount"].as_i64().unwrap_or(0))));
        blocks.push(notion::block("numbered_list_item", json!({"rich_text": text})));
    }
    blocks
}

/// The terms in an answer of the model, whatever it wrote around them.
fn terms(answer: &str) -> Vec<(String, String)> {
    let inner = answer.find('{').zip(answer.rfind('}')).and_then(|(start, end)| answer.get(start..=end)).unwrap_or_default();
    let answer: Value = serde_json::from_str(inner).unwrap_or_default();
    let term = |term: &Value| (kit::line(ui::text(term, "title")), ui::text(term, "explanation").trim().to_owned());
    kit::list(&answer["terms"]).iter().map(term).filter(|(title, text)| !title.is_empty() && !text.is_empty()).take(notion::BATCH - 1).collect()
}

async fn explain(key: &str, summary: &str) -> Result<Vec<(String, String)>, String> {
    let prompt = format!(
        "A student who is new to machine learning reads the abstract below. Pick the terms in it that the student is unlikely to know, \
         and explain each in one to three plain sentences, with a small example where it helps. \
         Answer with JSON only: {{\"terms\": [{{\"title\": \"the term\", \"explanation\": \"what it means\"}}]}}\n\nAbstract:\n{summary}"
    );
    let ask = json!({
        "model": MODEL, "messages": [{"role": "user", "content": prompt}],
        "response_format": {"type": "json_object"}, "max_completion_tokens": 6000,
    });
    let reply = Request::post("https://api.openai.com/v1/chat/completions", ask).bearer(key).timeout(120).send().await?;
    match reply.status {
        401 => return Err("OpenAI rejected the key. Check it in the extension settings.".into()),
        404 => return Err(format!("your OpenAI key cannot use the model {MODEL}")),
        _ => {}
    }
    let answer = reply.success()?.json()?;
    let terms = terms(ui::text(&answer["choices"][0]["message"], "content"));
    if terms.is_empty() { Err("the model gave no explanations".into()) } else { Ok(terms) }
}

fn explanation_blocks(terms: &[(String, String)]) -> Vec<Value> {
    let mut blocks = vec![notion::heading("Explanations", "blue")];
    for (title, explanation) in terms {
        let mut text = notion::bold(&format!("{title}: "));
        text.extend(notion::text(explanation).into_iter().take(notion::BATCH - 1));
        blocks.push(notion::block("paragraph", json!({"rich_text": text})));
    }
    blocks
}

async fn append(token: &str, page: &str, blocks: Vec<Value>) -> Result<(), String> {
    notion::call(token, Method::PATCH, &format!("blocks/{page}/children"), Some(json!({"children": blocks}))).await?;
    Ok(())
}

/// Saves the paper in Readwise Reader and its address there in Notion. Readwise keeps one copy of an address.
async fn to_reader(job: &Job, page: &str, paper: &Value) -> Result<(), String> {
    let mut tags = kit::list(&paper["topics"]).to_vec();
    if !ui::text(paper, "journal").is_empty() {
        tags.push(paper["journal"].clone());
    }
    let body = json!({
        "url": paper["url"], "title": paper["title"], "category": "pdf", "tags": tags,
        "summary": paper["summary"], "author": paper["authors"][0], "published_at": paper["date"],
    });
    let reply = Request::post("https://readwise.io/api/v3/save/", body).header("Authorization", format!("Token {}", job.reader)).timeout(30).send().await?;
    if reply.status == 401 {
        return Err("Readwise rejected the key. Check it in the extension settings.".into());
    }
    let address = ui::text(&reply.success()?.json()?, "url").to_owned();
    notion::call(&job.token, Method::PATCH, &format!("pages/{page}"), Some(json!({"properties": {"Reader Url": {"url": address}}}))).await?;
    Ok(())
}

// ---- Adding papers ----

struct Job {
    token: String,
    openai: String,
    reader: String,
    database: String,
    papers: Vec<Value>,
}

/// Creates the page of a paper, or returns nothing when there is one.
async fn add_page(job: &Job, table: &Table, paper: &Value) -> Result<Option<String>, String> {
    if find_paper(&job.token, table, paper).await?.is_some() {
        return Ok(None);
    }
    let (properties, children) = paper_page(paper);
    match table.create(&job.token, ui::text(paper, "title"), properties, children).await {
        Ok(page) => Ok(Some(page)),
        // The answer was lost. The page may be there all the same, and a second one must not be made.
        Err(trouble) if !trouble.sure => match find_paper(&job.token, table, paper).await {
            Ok(Some(page)) => Ok(Some(page)),
            _ => Err(format!("{}. Look in Notion before you try again.", trouble.text.trim_end_matches('.'))),
        },
        Err(trouble) => Err(trouble.text),
    }
}

async fn add_all(ctx: ExtensionContext, run: Arc<Run>, job: Job) -> Result<(), Fault> {
    let table = Table::open(&job.token, &job.database).await?;
    let mut added = 0;
    for paper in &job.papers {
        let title = kit::clip(ui::text(paper, "title"), 80);
        let tell = |text: String| {
            let told = run.append(&format!("{text}\n"));
            let _ = ctx.invalidate();
            told
        };
        run.add("now", format!("Adding “{title}”…"));
        let _ = ctx.invalidate();
        let page = match add_page(&job, &table, paper).await {
            Ok(Some(page)) => page,
            Ok(None) => {
                tell(format!("• {title}: already in the database"))?;
                continue;
            }
            Err(reason) => {
                tell(format!("• {title}: not added. {reason}"))?;
                continue;
            }
        };
        added += 1;
        run.add("added", added);
        tell(format!("• {title}: added"))?;
        if !job.reader.is_empty() {
            if let Err(reason) = to_reader(&job, &page, paper).await {
                tell(format!("  Not saved in Readwise Reader: {reason}"))?;
            }
        }
        run.add("now", format!("Completing “{title}”…"));
        let _ = ctx.invalidate();
        let explained = async {
            if job.openai.is_empty() || ui::text(paper, "summary").is_empty() { Ok(vec![]) } else { explain(&job.openai, ui::text(paper, "summary")).await }
        };
        let (explained, cited) = tokio::join!(explained, references(paper));
        let explained = match explained {
            Ok(terms) if terms.is_empty() => Ok(()),
            Ok(terms) => append(&job.token, &page, explanation_blocks(&terms)).await,
            Err(reason) => Err(reason),
        };
        if let Err(reason) = explained {
            tell(format!("  No explanations: {reason}"))?;
        }
        let cited = match cited {
            Ok(cited) if cited.is_empty() => Err("Semantic Scholar knows none for this paper".into()),
            Ok(cited) => append(&job.token, &page, reference_blocks(&cited)).await,
            Err(reason) => Err(reason),
        };
        if let Err(reason) = cited {
            tell(format!("  No references: {reason}"))?;
        }
    }
    Ok(())
}

async fn papers_view(state: &mut Value) -> Value {
    let ids = paper_ids(&kit::query(state));
    let mut view = View::default();
    if ids.is_empty() {
        kit::change_top(state, &json!({"papers": []}));
        return kit::notice(state, view, "Paste a Link to arXiv", "Several links work too, for example https://arxiv.org/abs/1706.03762", &[]);
    }
    let papers = match lookup(&ids).await {
        Ok(papers) => papers,
        Err(reason) => {
            let again = view.act("Try Again", "again", Value::Null);
            return kit::notice(state, view, "arXiv Could Not Be Reached", &reason, &[again]);
        }
    };
    if papers.is_empty() {
        return kit::notice(state, view, "No Papers Found", "arXiv does not know this address.", &[]);
    }
    let addresses: Vec<&Value> = papers.iter().map(|paper| &paper["url"]).collect();
    let add = view.act(if papers.len() == 1 { "Add Paper" } else { "Add All Papers" }, "add", json!(addresses));
    let rows = papers.iter().map(|paper| {
        let facts = ["authors", "topics"].map(|name| kit::line(paper[name][0].as_str().unwrap_or_default()));
        kit::row(ui::text(paper, "url"), ui::text(paper, "title"), "", "📄", &[&facts[0], &facts[1]], std::slice::from_ref(&add))
    });
    let root = ui::node("List", json!({"searchBarPlaceholder": "Paste links to arXiv"}), rows.collect());
    kit::change_top(state, &json!({"papers": papers}));
    kit::finish(state, view, "Add Research Papers", root)
}

fn progress_view(state: &mut Value, payload: &Value) -> Value {
    let mut view = View::default();
    let Some(now) = task::run(payload).map(|run| run.snapshot()) else {
        kit::pop(state);
        return kit::message(state, view, "Nothing Is Being Added", "", &[]);
    };
    let added = usize::try_from(now.extra["added"].as_u64().unwrap_or(0)).unwrap_or(0);
    let back = |view: &mut View| view.act("Add Other Papers", "back", Value::Null);
    let (title, text, actions) = match now.phase {
        Phase::Working => ("Adding to Notion".into(), format!("{}{}", now.text, ui::text(&now.extra, "now")), vec![view.act("Stop", "stop", Value::Null)]),
        Phase::Stopped => ("Stopped".into(), now.text, vec![back(&mut view)]),
        Phase::Failed(fault) => ("Failed to Add the Papers".into(), format!("{}{}", now.text, fault.text), vec![back(&mut view), view.act("Open Settings", "settings", Value::Null)]),
        Phase::Done if added == 0 => ("No New Papers Added".into(), now.text, vec![back(&mut view)]),
        Phase::Done => (format!("Added {}", kit::count(added, "Paper")), now.text, vec![back(&mut view)]),
    };
    kit::message(state, view, &title, &text, &actions)
}

// ---- The database ----

fn database_request(page: &str) -> Value {
    let column = |kind: &str| {
        let content = if kind == "multi_select" { json!({"options": []}) } else { json!({}) };
        let mut column = Map::new();
        column.insert("type".into(), json!(kind));
        column.insert(kind.into(), content);
        Value::Object(column)
    };
    let status = [("Not read", "gray"), ("In progress", "blue"), ("Read", "green")].map(|(name, color)| json!({"name": name, "color": color}));
    let properties = json!({
        "Title": column("title"), "Tags": column("multi_select"), "Category": column("multi_select"), "Authors": column("multi_select"),
        "Status": {"type": "select", "select": {"options": status}},
        "URL": column("url"), "Date": column("date"), "Reader Url": column("url"),
    });
    json!({"parent": {"type": "page_id", "page_id": page}, "title": notion::text(DATABASE), "initial_data_source": {"properties": properties}})
}

fn recent(time: &Value, now: DateTime<Utc>) -> bool {
    let time = time.as_str().and_then(|text| DateTime::parse_from_rfc3339(text).ok());
    time.is_some_and(|time| now.signed_duration_since(time).num_minutes() < RECENT)
}

/// A database of ours that appeared in the page a moment ago.
async fn fresh_database(token: &str, page: &str) -> Result<Option<String>, String> {
    let mut cursor = String::new();
    for _ in 0..10 {
        let reply = notion::call(token, Method::GET, &format!("blocks/{page}/children?page_size=100{cursor}"), None).await?;
        let mut found = kit::list(&reply["results"]).iter().filter(|block| block["child_database"]["title"] == DATABASE && recent(&block["created_time"], Utc::now()));
        if let Some(block) = found.next() {
            return Ok(notion::id(ui::text(block, "id")));
        }
        match reply["next_cursor"].as_str() {
            Some(next) => cursor = format!("&start_cursor={}", kit::encode(next)),
            None => break,
        }
    }
    Ok(None)
}

async fn create_database(token: &str, page: &str) -> Result<String, String> {
    if let Some(there) = fresh_database(token, page).await? {
        return Ok(there);
    }
    match notion::call(token, Method::POST, "databases", Some(database_request(page))).await {
        Ok(made) => notion::id(ui::text(&made, "id")).ok_or_else(|| "Notion returned an answer that could not be read. Look at the page before you try again.".into()),
        Err(trouble) if !trouble.sure => match fresh_database(token, page).await {
            Ok(Some(there)) => Ok(there),
            _ => Err(format!("{}. Look at the page in Notion before you try again.", trouble.text.trim_end_matches('.'))),
        },
        Err(trouble) => Err(trouble.text),
    }
}

async fn pages_view(state: &mut Value, token: &str) -> Value {
    let mut view = View::default();
    let ask = json!({
        "query": kit::query(state).trim(), "page_size": 10, "filter": {"value": "page", "property": "object"},
        "sort": {"direction": "descending", "timestamp": "last_edited_time"},
    });
    let found = match notion::call(token, Method::POST, "search", Some(ask)).await {
        Ok(found) => found,
        Err(trouble) => {
            let actions = [view.act("Try Again", "again", Value::Null), view.act("Open Settings", "settings", Value::Null)];
            return kit::notice(state, view, "Your Pages Could Not Be Loaded", &trouble.text, &actions);
        }
    };
    let mut rows = vec![];
    for (id, title, icon) in kit::list(&found["results"]).iter().filter_map(notion::page) {
        let action = view.act("Create Database", "create", id.as_str());
        rows.push(kit::row(&id, &title, "", &icon, &[], &[action]));
    }
    if rows.is_empty() {
        return kit::notice(state, view, "No Pages Found", "Only pages that are shared with your connection in Notion appear here.", &[]);
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search for the page that gets the database"}), rows);
    kit::finish(state, view, "Create Research Database", root)
}

fn made_view(state: &mut Value) -> Value {
    let id = ui::text(&kit::top(state), "id").to_owned();
    let mut view = View::default();
    let action = view.act("Copy and Open Settings", "copy-key", id.as_str());
    kit::message(state, view, "Database Created", &format!("Its id is {id}\n\nCopy it and enter it as Notion Database Key in the settings of Add Research Papers."), &[action])
}

// ---- Concepts ----

/// A page with exactly this title that was made a moment ago.
async fn fresh_concept(token: &str, table: &Table, title: &str) -> Result<bool, String> {
    let ask = json!({
        "filter": {"property": table.title, "title": {"equals": title}},
        "sorts": [{"timestamp": "created_time", "direction": "descending"}], "page_size": 1,
    });
    Ok(table.query(token, ask).await?.first().is_some_and(|page| recent(&page["created_time"], Utc::now())))
}

async fn add_concept(token: &str, key: &str, title: &str, markdown: &str) -> Result<String, String> {
    let table = Table::open(token, key).await?;
    if fresh_concept(token, &table, title).await? {
        return Ok(format!("“{}” was added a moment ago, so it was not added again", kit::clip(title, 60)));
    }
    let mut blocks = notion::blocks(markdown);
    let rest = blocks.split_off(blocks.len().min(notion::BATCH));
    let page = match table.create(token, title, Map::new(), blocks).await {
        Ok(page) => page,
        Err(trouble) if !trouble.sure => {
            if !fresh_concept(token, &table, title).await.unwrap_or(false) {
                return Err(format!("{}. Look in Notion before you try again.", trouble.text.trim_end_matches('.')));
            }
            let missing = if rest.is_empty() { "" } else { ", but only its first part" };
            return Ok(format!("Concept added{missing}"));
        }
        Err(trouble) => return Err(trouble.text),
    };
    for part in rest.chunks(notion::BATCH) {
        if append(token, &page, part.to_vec()).await.is_err() {
            return Ok("Concept added, but the end of the text is missing".into());
        }
    }
    Ok("Concept added".into())
}

async fn concept_view(state: &mut Value, token: &str, key: &str) -> Value {
    let (screen, title) = (kit::top(state), kit::query(state));
    let (text, title) = (ui::text(&screen, "text"), kit::line(&title));
    let mut view = View::default();
    let known = async {
        let table = Table::open(token, key).await?;
        let ask = json!({
            "filter": {"property": table.title, "title": {"contains": title}},
            "sorts": [{"timestamp": "created_time", "direction": "descending"}], "page_size": 15,
        });
        table.query(token, ask).await
    };
    let known = match known.await {
        Ok(known) => known,
        Err(reason) => {
            let actions = [view.act("Try Again", "again", Value::Null), view.act("Open Settings", "settings", Value::Null)];
            return kit::notice(state, view, "The Concepts Could Not Be Loaded", &reason, &actions);
        }
    };
    let add = view.act("Add Concept", "concept", title.as_str());
    let ready = match (text.trim().is_empty(), title.is_empty()) {
        (true, true) => "Copy a text and type a name",
        (true, false) => "The clipboard is empty",
        (false, true) => "Type a name",
        (false, false) => "Ready",
    };
    let shown = kit::answer_markdown(&kit::clip(text, 20_000));
    let mut rows = vec![kit::row("new", if title.is_empty() { "New Concept" } else { &title }, "", "➕", &[ready], std::slice::from_ref(&add))];
    for (id, title, icon) in known.iter().filter_map(notion::page) {
        rows.push(kit::row(&id, &title, "", &icon, &["in the database"], std::slice::from_ref(&add)));
    }
    for row in &mut rows {
        kit::aside(row, &shown, vec![]);
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Concept name", "isShowingDetail": true}), rows);
    kit::finish(state, view, "Add Concept", root)
}

// ---- Commands ----

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut root = json!({"screen": command, "q": ""});
    if command == "addConcept" && op == "extension:run-command" {
        root = json!({"screen": command, "q": "", "text": kit::clipboard_text(ctx).await?});
    }
    let step = kit::step(ctx, op, payload, state, root).await?;
    if let Step::Done(reply) = step {
        return Ok(reply);
    }
    let token = match kit::key(payload, "notionApiKey", "Notion token") {
        Ok(token) => token,
        Err(reason) => {
            let help = format!("{reason}. Create an internal connection at notion.so/profile/integrations, copy its token, and share your pages with it.");
            return Ok(kit::needs_settings(state, "Connect Notion", &help));
        }
    };
    let (setting, help) = match command {
        "addPaper" => ("databaseKey", "Run Create Research Database first. Then enter the id it shows as Notion Database Key."),
        "addConcept" => ("conceptDatabaseKey", "Enter the id of the database for your concepts, and share that database with your connection in Notion."),
        _ => ("", ""),
    };
    let key = kit::preference(payload, setting);
    if key.is_empty() && !setting.is_empty() {
        return Ok(kit::needs_settings(state, "Choose a Database", help));
    }
    if let Step::Verb(verb, data) = step {
        match verb.as_str() {
            "add" => {
                let papers = kit::list(&kit::top(state)["papers"]).to_vec();
                if papers.is_empty() {
                    return Err("There are no papers to add".into());
                }
                let optional = |name: &str, label: &str| if kit::preference(payload, name).is_empty() { Ok(String::new()) } else { kit::key(payload, name, label) };
                let job = Job { token, openai: optional("openaiApiKey", "OpenAI key")?, reader: optional("readerApiKey", "Readwise key")?, database: key, papers };
                task::start(ctx, payload, |ctx, run| add_all(ctx, run, job))?;
                // The links are done with; the next ones start with an empty field.
                kit::change_top(state, &json!({"q": "", "papers": []}));
                kit::push(state, json!({"screen": "work", "live": true}));
                return Ok(progress_view(state, payload));
            }
            "stop" => {
                if let Some(run) = task::run(payload) {
                    run.stop().await;
                }
            }
            "create" => {
                let id = create_database(&token, data.as_str().unwrap_or_default()).await?;
                kit::push(state, json!({"screen": "made", "id": id}));
                return Ok(kit::say(made_view(state), "Database created"));
            }
            "copy-key" => {
                ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await?;
                return kit::settings(ctx).await;
            }
            "concept" => {
                let (title, text) = (data.as_str().unwrap_or_default(), kit::top(state)["text"].clone());
                let text = text.as_str().unwrap_or_default();
                if title.is_empty() || text.trim().is_empty() {
                    return Err(if title.is_empty() { "Type a name for the concept" } else { "The clipboard is empty. Copy the text of the concept, then open the command again." }.into());
                }
                let said = add_concept(&token, &key, title, text).await?;
                kit::change_top(state, &json!({"q": ""}));
                return Ok(kit::say(concept_view(state, &token, &key).await, &said));
            }
            _ => {}
        }
    }
    Ok(match ui::text(&kit::top(state), "screen") {
        "work" => progress_view(state, payload),
        "made" => made_view(state),
        "createDatabase" => pages_view(state, &token).await,
        "addConcept" => concept_view(state, &token, &key).await,
        "addPaper" => papers_view(state).await,
        _ => return Ok(sdk::unchanged()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn papers_are_found_in_any_text() {
        let text = "см. https://arxiv.org/abs/1706.03762v7, http://arxiv.org/pdf/2005.14165.pdf и https://www.arxiv.org/pdf/hep-th/9901001 https://arxiv.org/abs/1706.03762v7 https://arxiv.org/list/cs.AI https://e.org/abs/1706.03762";
        assert_eq!(paper_ids(text), ["1706.03762v7", "2005.14165", "hep-th/9901001"]);
        assert!(paper_ids("").is_empty() && paper_ids("arxiv.org/abs/").is_empty() && paper_ids("arxiv.org/abs/👋").is_empty());
    }

    #[test]
    fn the_feed_becomes_papers() {
        let feed = "<feed><title>q</title><entry><id>http://arxiv.org/abs/1.2v3</id><title>A &amp;\n  B</title><summary> S $x$ </summary><category term=\"cs.CL\" scheme=\"s\"/><category term=\"zz.Q\"/><published>2017-06-12T17:57:34Z</published><arxiv:journal_ref xmlns=\"a\">J 1</arxiv:journal_ref><author><name>Имя</name></author><author><name>N. Two</name></author></entry></feed>";
        let papers = papers(feed);
        assert_eq!(papers[0], json!({"url": "https://arxiv.org/pdf/1.2v3", "title": "A & B", "summary": "S $x$", "date": "2017-06-12", "authors": ["Имя", "N. Two"], "journal": "J 1", "topics": ["Computation and Language", "zz.Q"]}));
        assert!(super::papers("").is_empty() && super::papers("<entry><id>x</id>").is_empty());
    }

    #[test]
    fn names_fit_into_columns() {
        assert_eq!(options(&json!(["Distributed, Parallel", "A", "A", "", 1])), json!([{"name": "Distributed Parallel"}, {"name": "A"}]));
        assert_eq!(options(&Value::Null), json!([]));
        let (properties, children) = paper_page(&json!({"authors": ["A"], "summary": "s"}));
        assert_eq!((&properties["Date"], children.len()), (&json!({"date": null}), 3));
    }

    #[test]
    fn answers_of_the_model_are_read() {
        assert_eq!(terms("```json\n{\"terms\": [{\"title\": \"RL\", \"explanation\": \"x\"}, {\"title\": \"\"}]}\n```"), [("RL".to_owned(), "x".to_owned())]);
        assert!(terms("no").is_empty() && terms("}{").is_empty());
    }

    #[test]
    fn only_new_pages_count_as_recent() {
        let now = DateTime::parse_from_rfc3339("2026-12-25T10:09:59Z").unwrap().to_utc();
        assert!(recent(&json!("2026-12-25T10:00:00.000Z"), now) && !recent(&json!("2026-12-25T09:59:00.000Z"), now) && !recent(&Value::Null, now));
    }
}
