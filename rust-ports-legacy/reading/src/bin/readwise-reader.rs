use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    sync::{atomic::{AtomicU64, Ordering}, Mutex},
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_reading_ports::{action, api::Api, browser, detail, dropdown, field, list, node, open, plain_markdown, row, text, toast, web_url};

const ID: &str = "com.tezbar.native.readwise-reader";
const COMMANDS: &[&str] = &["open-inbox", "open-later", "open-archive", "open-home", "save-link",
    "save-links", "save-selection", "save-clipboard", "search", "open-shortlist", "list-documents"];
const VIEWS: &[(&str, &str)] = &[("new", "New"), ("shortlist", "Shortlist"), ("feed", "Feed"), ("later", "Later"), ("archive", "Archive")];
const CATEGORIES: &[&str] = &["article", "email", "rss", "highlight", "note", "pdf", "epub", "tweet", "video"];
const SORTS: &[(&str, &str)] = &[("last_moved_at","Date Moved"),("saved_at","Date Saved"),
    ("published_date","Date Published"),("last_opened_at","Date Last Opened"),("author","Author"),
    ("category","Category"),("word_count","Length"),("reading_progress","Progress"),("title","Title"),
    ("random","Random")];
const MAX_BATCH: usize = 5;
static NEXT: AtomicU64 = AtomicU64::new(1);

fn navigation(command: &str) -> Option<&'static str> {
    Some(match command {
        "open-inbox" => "new",
        "open-later" => "later",
        "open-archive" => "archive",
        "open-home" => "home",
        "open-shortlist" => "shortlist",
        "search" => "search",
        _ => return None,
    })
}

fn reader_target(path: &str, prefs: &Value) -> String {
    if prefs["openInDesktopApp"] == true {
        format!("wiseread://{path}")
    } else {
        format!("https://read.readwise.io/{path}")
    }
}

fn metadata(input: &Value) -> Result<Value, String> {
    let author = text(input, "author").trim();
    let tag_text = text(input, "tags");
    if author.len() > 512 || author.chars().any(char::is_control) || tag_text.len() > 2048 {
        return Err("Author or tags exceed the allowed length".into());
    }
    let mut body = json!({"saved_using":"tezbar"});
    if !author.is_empty() {
        body["author"] = json!(author);
    }
    let mut seen = HashSet::new();
    let tags: Vec<_> = tag_text.split(',').map(str::trim).filter(|t| !t.is_empty() && seen.insert(*t)).collect();
    if tags.len() > 25 || tags.iter().any(|tag| tag.len() > 100 || tag.chars().any(char::is_control)) {
        return Err("Use up to 25 tags of 100 bytes each".into());
    }
    if !tags.is_empty() {
        body["tags"] = json!(tags);
    }
    Ok(body)
}

async fn save(api: &Api, link: &str, mut body: Value) -> Result<(), String> {
    body["url"] = json!(link);
    let reply = api.post("/api/v3/save/", &body).await?;
    if text(&reply, "id").is_empty() {
        return Err("Readwise did not confirm the save. Check Reader before trying again.".into());
    }
    Ok(())
}

async fn single(ctx: &ExtensionContext, command: &str, payload: &Value) -> Result<(), String> {
    let api = Api::new(text(&payload["preferences"], "token"))?;
    let args = &payload["argumentValues"];
    let details = metadata(args)?;
    let input = match command {
        "save-selection" => {
            ctx.host("host.selection.read", json!({"kind":"text"})).await
                .map_err(|_| "Couldn't read the selection. Enter a URL in Save Link or copy it and run Save Clipboard.")?
        }
        "save-clipboard" => {
            ctx.host("host.clipboard.read", json!({"format":"text"})).await?
        }
        "save-link" if !text(args, "url").trim().is_empty() => args["url"].clone(),
        "save-link" => json!(browser::active_tab().await.ok_or("No active browser URL. Enter a URL in Save Link.")?),
        _ => return Err("Unknown Reader command".into()),
    };
    let link = web_url(input.as_str().unwrap_or_else(|| text(&input, "text"))).ok_or(
        if command == "save-selection" {
            "Select one HTTP or HTTPS URL without credentials, or enter it in Save Link."
        } else {
            "Provide a single HTTP or HTTPS URL without credentials"
        }
    )?;
    save(&api, link.as_str(), details).await
}

fn batch_form(id: &str, values: &Value, message: &str) -> Value {
    sdk::view("Save Links", node("Form", json!({"actionIds":[id]}), vec![
        node("Form.TextArea", json!({"id":format!("{id}-urls"),"title":"URLs","placeholder":"Enter one URL per line",
            "value":text(values,"urls"),"error":message}), vec![]),
        field("Form.TextField",&format!("{id}-author"),"Author",text(values,"author")),
        field("Form.TextField",&format!("{id}-tags"),"Tags",text(values,"tags")),
    ]), vec![action(id,"Save to Reader","submit-form")])
}

fn batch_input(input: &str) -> Result<Vec<String>, String> {
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    if input.len() > 24_000 {
        return Err("The list of URLs is too large".into());
    }
    for input in input.split_whitespace() {
        let url = web_url(input).ok_or("All entries must be HTTP or HTTPS URLs without credentials")?.to_string();
        if seen.insert(url.clone()) {
            links.push(url);
        }
    }
    if links.is_empty() || links.len() > MAX_BATCH {
        return Err(format!("Enter 1 to {MAX_BATCH} distinct URLs per batch"));
    }
    Ok(links)
}

async fn page(state: &mut Value, more: bool) -> Result<(), String> {
    let api = Api::new(text(&state["prefs"],"token"))?;
    let mut query = vec![("location",text(state,"location"))];
    if !text(state,"category").is_empty() {
        query.push(("category",text(state,"category")));
    }
    let cursor = text(state,"cursor").to_owned();
    if more {
        if cursor.is_empty() || state["used"].as_array().is_some_and(|used| used.iter().any(|item| item == &cursor)) {
            return Err("No further Reader pages".into());
        }
        query.push(("pageCursor", &cursor));
    }
    let reply = api.get("/api/v3/list/", &query).await?;
    let docs = reply["results"].as_array().ok_or("Readwise returned an invalid document list")?;
    let mut list = if more { state["docs"].as_array().cloned().unwrap_or_default() } else { vec![] };
    let mut seen: HashSet<String> = list.iter().map(|d| text(d,"id").to_owned()).collect();
    for doc in docs {
        let id = text(doc,"id");
        if !id.is_empty() && id.len() <= 128 && seen.insert(id.to_owned()) {
            list.push(json!({
                "id":id, "title":bounded(doc,"title",512), "author":bounded(doc,"author",256),
                "summary":bounded(doc,"summary",2500), "site_name":bounded(doc,"site_name",256),
                "category":bounded(doc,"category",64), "url":bounded(doc,"url",4096),
                "source_url":bounded(doc,"source_url",4096), "last_moved_at":bounded(doc,"last_moved_at",128),
                "saved_at":bounded(doc,"saved_at",128), "published_date":bounded(doc,"published_date",128),
                "last_opened_at":bounded(doc,"last_opened_at",128), "word_count":doc["word_count"].as_u64(),
                "reading_progress":doc["reading_progress"].as_f64(),
                "tags":doc["tags"].as_object().map(|tags| tags.values().take(25)
                    .map(|tag| bounded(tag,"name",128)).collect::<Vec<_>>().join(", ")).unwrap_or_default()
            }));
        }
        if list.len() == 500 {
            break;
        }
    }
    if !more {
        state["used"] = json!([]);
    } else if let Some(used) = state["used"].as_array_mut() {
        used.push(json!(cursor));
    }
    let next = text(&reply,"nextPageCursor");
    state["cursor"] = if list.len() < 500 && next.len() <= 2048 && !state["used"].as_array().is_some_and(|used| used.iter().any(|item| item == next)) {
        json!(next)
    } else { json!("") };
    state["docs"] = json!(list);
    state["revision"] = json!(state["revision"].as_u64().unwrap_or_default() + 1);
    Ok(())
}

fn bounded(data: &Value, key: &str, max: usize) -> String {
    text(data,key).chars().take(max).collect()
}

fn sort_value(row: &Value, key: &str, seed: u64) -> (bool, u64, String) {
    match key {
        "random" => {
            let mut hash = DefaultHasher::new();
            (seed, text(row,"id")).hash(&mut hash);
            (true, hash.finish(), String::new())
        }
        "word_count" => (row[key].is_number(), row[key].as_u64().unwrap_or_default(), String::new()),
        "reading_progress" => (row[key].is_number(), (row[key].as_f64().unwrap_or_default().clamp(0.0,1.0) * 1_000_000.0) as u64, String::new()),
        _ => (!text(row,key).is_empty(), 0, text(row,key).to_lowercase()),
    }
}

fn descending(key: &str) -> bool {
    !matches!(key, "author" | "category" | "title" | "random")
}

fn documents(state: &Value, message: Option<&str>) -> Value {
    let key = text(state,"sort");
    let query = text(state,"query");
    let lowered = query.to_lowercase();
    let mut docs: Vec<_> = state["docs"].as_array().into_iter().flatten().enumerate()
        .filter(|(_, doc)| ["title","author","site_name","summary","tags"].iter().any(|key| text(doc,key).to_lowercase().contains(&lowered)))
        .collect();
    docs.sort_by_cached_key(|(_, row)| {
        let (present, number, label) = sort_value(row,key,state["seed"].as_u64().unwrap_or(0));
        (!present, number, label)
    });
    if state["descending"] == true {
        let present = docs.iter().take_while(|(_, row)| sort_value(row,key,0).0).count();
        docs[..present].reverse();
    }
    let mut actions = vec![action("refresh","Refresh","Action")];
    if !text(state,"cursor").is_empty() { actions.push(action("more","Load More","Action")); }
    actions.push(action("category:","All Categories","Action"));
    for category in CATEGORIES {
        actions.push(action(&format!("category:{category}"),&format!("Filter by {category}"),"Action"));
    }
    for (sort, label) in SORTS {
        actions.push(action(&format!("sort:{sort}"),&format!("Sort by {label}"),"Action"));
    }
    if key == "random" { actions.push(action("shuffle","Reshuffle","Action")); }
    else { actions.push(action("direction","Toggle Sort Direction","Action")); }
    let offset = state["offset"].as_u64().unwrap_or_default() as usize;
    if offset > 0 { actions.push(action("earlier","Previous Loaded Results","Action")); }
    if docs.len() > offset + 100 { actions.push(action("later","More Loaded Results","Action")); }
    let revision = state["revision"].as_u64().unwrap_or_default();
    let global_actions: Vec<_> = actions.iter().map(|a| text(a,"id").to_owned()).collect();
    let mut rows = Vec::new();
    for (index, doc) in docs.into_iter().skip(offset).take(100) {
        let mut ids = Vec::new();
        for (kind, title, url_field) in [("reader","Open Article in Readwise","url"),("source","Open Article in Source Website","source_url")] {
            if web_url(text(doc,url_field)).is_some() {
                let id = format!("{kind}:{revision}:{index}");
                actions.push(action(&id,title,"Action.OpenInBrowser"));
                ids.push(id);
            }
        }
        ids.extend(global_actions.iter().cloned());
        let title = text(doc,"title");
        let progress = doc["reading_progress"].as_f64().map(|v| format!("{:.0}%",v.clamp(0.0,1.0)*100.0)).unwrap_or_default();
        rows.push(row(text(doc,"id"),if title.is_empty() {"Untitled"} else {title},text(doc,"author"),&ids,vec![
            detail(&plain_markdown(text(doc,"summary")),&[
                ("Author",text(doc,"author")),("Website",text(doc,"site_name")),("Category",text(doc,"category")),
                ("Tags",text(doc,"tags")),("Progress",&progress),
            ])
        ]));
    }
    if rows.is_empty() {
        rows.push(row("status",message.unwrap_or("No documents found"),"", &global_actions,vec![]));
    }
    let title = format!("Reader Documents - {}", text(state,"location"));
    let frame = list(&title, query, actions, rows, Some(dropdown("location",text(state,"location"),VIEWS)));
    match message { Some(message) => toast(frame,false,message), None => frame }
}

#[derive(Default)]
struct Reader {
    current_forms: Mutex<HashMap<u64, String>>,
}

impl Reader {
    fn issue_form(&self, session: u64, values: &Value, message: &str) -> Value {
        let id = format!("save-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.current_forms.lock().unwrap().insert(session, id.clone());
        batch_form(&id, values, message)
    }

    async fn batch(&self, session: u64, id: &str, payload: &Value) -> CoreResult {
        {
            let mut forms = self.current_forms.lock().unwrap();
            if forms.get(&session).is_none_or(|current| current != id) {
                return Err("The save action has expired".into());
            }
            // Cancellation can discard the SDK snapshot after Reader has accepted a POST.
            forms.remove(&session);
        }
        // Beta.24 keeps local edits when an incoming field repeats its ID and value.
        // Bind input IDs to this form so a fresh view uses its cleared or remaining URLs.
        let fields = &payload["formValues"];
        let values = json!({
            "urls": text(fields, &format!("{id}-urls")),
            "author": text(fields, &format!("{id}-author")),
            "tags": text(fields, &format!("{id}-tags")),
        });
        let prepared = (|| Ok::<_, String>((batch_input(text(&values,"urls"))?, metadata(&values)?, Api::new(text(&payload["preferences"],"token"))?)))();
        let (links, body, api) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => return Ok(self.issue_form(session, &values, &error)),
        };
        for (index, link) in links.iter().enumerate() {
            if let Err(error) = save(&api, link, body.clone()).await {
                let mut remaining = values.clone();
                remaining["urls"] = json!(links[index..].join("\n"));
                let message = format!("{index}/{} confirmed. Stopped on the first error. {error}", links.len());
                return Ok(toast(self.issue_form(session, &remaining, &message), false, &message));
            }
        }
        Ok(toast(self.issue_form(session, &Value::Null, ""), true, &format!("Saved {} links to Reader", links.len())))
    }
}

impl Extension for Reader {
    fn id(&self) -> &'static str { ID }
    fn version(&self) -> &'static str { env!("CARGO_PKG_VERSION") }
    fn commands(&self) -> &'static [&'static str] { COMMANDS }

    fn handle<'a>(&'a self, ctx: &'a ExtensionContext, command: &'a str, operation: &'a str, payload: &'a Value, state: &'a mut Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let prefs = &payload["preferences"];
            let id = text(payload,"actionId");
            match (command, operation) {
                ("save-links", "extension:run-command") => {
                    let session = NEXT.fetch_add(1, Ordering::Relaxed);
                    *state = json!({"formSession":session});
                    Ok(self.issue_form(session, &Value::Null, ""))
                }
                ("save-links", "extension:invoke-action") => {
                    let session = state["formSession"].as_u64().ok_or("The save action has expired")?;
                    self.batch(session, id, payload).await
                }
                ("save-links", "extension:dispose-session") => {
                    if let Some(session) = state["formSession"].as_u64() {
                        self.current_forms.lock().unwrap().remove(&session);
                    }
                    Ok(sdk::unchanged())
                }
                ("list-documents", "extension:run-command") => {
                    let location = text(prefs,"defaultListLocation");
                    let location = if VIEWS.iter().any(|(v,_)| *v == location) {location} else {"shortlist"};
                    let sort = text(prefs,"defaultSortBy");
                    let sort = if SORTS.iter().any(|(v,_)| *v == sort) {sort} else {"last_moved_at"};
                    *state = json!({"prefs":prefs,"location":location,"sort":sort,"descending":descending(sort),
                        "seed":NEXT.fetch_add(1,Ordering::Relaxed)});
                    let error = page(state,false).await.err();
                    Ok(documents(state,error.as_deref()))
                }
                ("list-documents", "extension:search-text-changed") => {
                    state["query"] = json!(bounded(payload,"searchText",512));
                    state["offset"] = json!(0);
                    Ok(documents(state,None))
                }
                ("list-documents", "extension:invoke-action") => {
                    if let Some((kind,index)) = id.split_once(':').filter(|(kind,_)| matches!(*kind,"reader"|"source")) {
                        let (revision,index) = index.split_once(':').ok_or("Invalid document action")?;
                        if revision.parse::<u64>().ok() != state["revision"].as_u64() { return Err("Document action expired".into()); }
                        let index: usize = index.parse().map_err(|_| "Invalid document action")?;
                        let doc = state["docs"].get(index).ok_or("Document is unavailable")?;
                        let url = web_url(text(doc,if kind == "reader" {"url"} else {"source_url"})).ok_or("No valid article link")?;
                        let target = if kind == "reader" {
                            if url.scheme() != "https" || url.host_str() != Some("read.readwise.io") || url.port().is_some() {
                                return Err("Invalid Reader link".into());
                            }
                            reader_target(&url[url::Position::BeforePath..].trim_start_matches('/'), &state["prefs"])
                        } else { url.to_string() };
                        open(ctx,&target).await?;
                        return Ok(sdk::unchanged());
                    }
                    let reload = if id == "location" {
                        let location = text(&payload["formValues"],"value");
                        if !VIEWS.iter().any(|(v,_)| *v == location) { return Err("Unknown Reader location".into()); }
                        state["location"] = json!(location);
                        true
                    } else if let Some(category) = id.strip_prefix("category:") {
                        if !category.is_empty() && !CATEGORIES.contains(&category) { return Err("Unknown Reader category".into()); }
                        state["category"] = json!(category);
                        true
                    } else if let Some(sort) = id.strip_prefix("sort:") {
                        if !SORTS.iter().any(|(value,_)| *value == sort) { return Err("Unknown sort".into()); }
                        state["sort"] = json!(sort);
                        state["descending"] = json!(descending(sort));
                        false
                    } else {
                        match id {
                            "direction" => state["descending"] = json!(state["descending"] != true),
                            "shuffle" => state["seed"] = json!(NEXT.fetch_add(1,Ordering::Relaxed)),
                            "refresh" | "more" => (),
                            "earlier" | "later" => {
                                let offset = state["offset"].as_u64().unwrap_or_default();
                                state["offset"] = json!(if id == "later" { (offset + 100).min(500) } else { offset.saturating_sub(100) });
                            }
                            _ => return Err("Unknown Reader action".into()),
                        }
                        id == "refresh"
                    };
                    if reload { state["docs"] = json!([]); state["cursor"] = json!(""); state["offset"] = json!(0); }
                    let error = if reload || id == "more" { page(state,id=="more").await.err() } else { None };
                    Ok(documents(state,error.as_deref()))
                }
                (_, "extension:run-command") => {
                    if let Some(path) = navigation(command) {
                        open(ctx,&reader_target(path,prefs)).await?;
                        return Ok(sdk::no_view("Opened Reader"));
                    }
                    match single(ctx,command,payload).await {
                        Ok(()) => Ok(toast(sdk::no_view("Saved to Reader"),true,"Saved to Reader")),
                        Err(error) => Ok(toast(sdk::no_view(&error),false,&error)),
                    }
                }
                _ => Ok(sdk::unchanged()),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_visible_replies::serve(Reader::default()).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
