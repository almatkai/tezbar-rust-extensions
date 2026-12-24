use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_reading_ports::{action, api::{Api, SERVICE}, copy, detail, dropdown, list, open, plain_markdown, row, text, toast, web_url};

const COMMANDS: &[&str] = &["dailyreview", "library", "highlights", "books", "tags"];
const CATEGORIES: &[(&str, &str)] = &[("", "All Sources"), ("books", "Books"), ("articles", "Articles"),
    ("tweets", "Tweets"), ("podcasts", "Podcasts"), ("supplementals", "Supplementals")];

fn route(command: &str) -> Option<(&'static str, &'static str)> {
    match command {
        "books" => Some(("/api/v2/books/", "Browse Library")),
        "highlights" => Some(("/api/v2/highlights/", "Browse Highlights")),
        "tags" => Some(("/api/v2/all_highlight_tags/", "Browse Highlight Tags")),
        _ => None,
    }
}

fn page_link(result: &Value, key: &str, path: &str) -> Option<u64> {
    let url = web_url(text(result, key))?;
    if url.origin().ascii_serialization() != SERVICE || url.path().trim_end_matches('/') != path.trim_end_matches('/') {
        return None;
    }
    url.query_pairs().find(|(key, _)| key == "page")?.1.parse().ok().filter(|page| *page > 0)
}

async fn fetch(state: &mut Value, command: &str, page: u64) -> Result<(), String> {
    let (path, _) = route(command).ok_or("Unknown Readwise command")?;
    let api = Api::new(text(&state["prefs"],"token"))?;
    let size = text(&state["prefs"],"pageSize").trim();
    let size = if size.is_empty() { 500 } else {
        size.parse::<u16>().ok().filter(|value| (1..=1000).contains(value))
            .ok_or("Set Page Size to a whole number from 1 to 1000")?
    };
    let size = size.to_string();
    let current = page.to_string();
    let mut query = vec![("page_size", size.as_str()), ("page", current.as_str())];
    let category = text(state,"category");
    if command == "books" && !category.is_empty() {
        query.push(("category",category));
    }
    let book = state["bookId"].as_u64().map(|id| id.to_string());
    if let Some(book) = &book {
        query.push(("book_id",book));
    }
    let response = api.get(path,&query).await?;
    let items = response["results"].as_array().ok_or("Readwise returned an invalid result list")?;
    let normalized: Vec<_> = items.iter().take(1000).filter_map(|value| normalize(command,value)).collect();
    state["items"] = json!(normalized);
    state["offset"] = json!(0);
    state["revision"] = json!(state["revision"].as_u64().unwrap_or_default() + 1);
    state["page"] = json!(page);
    state["next"] = json!(page_link(&response,"next",path).filter(|next| *next > page));
    state["previous"] = json!(page_link(&response,"previous",path).filter(|prior| *prior < page));
    Ok(())
}

fn bounded(item: &Value, field: &str, max: usize) -> String {
    text(item,field).chars().take(max).collect()
}

fn normalize(command: &str, item: &Value) -> Option<Value> {
    let tags = item["tags"].as_array().into_iter().flatten().take(30)
        .map(|tag| bounded(tag,"name",128)).collect::<Vec<_>>().join(", ");
    Some(match command {
        "books" => json!({"id":item["id"].as_u64()?, "title":bounded(item,"title",512), "author":bounded(item,"author",512),
            "category":bounded(item,"category",128), "note":bounded(item,"document_note",3000), "tags":tags,
            "count":item["num_highlights"], "url":bounded(item,"highlights_url",4096), "last":bounded(item,"last_highlight_at",128)}),
        "highlights" => json!({"id":item["id"].as_u64()?, "title":bounded(item,"text",140), "note":bounded(item,"note",3000),
            "highlight":bounded(item,"text",8192), "tags":tags, "url":bounded(item,"url",4096),
            "book":item["book_id"].as_u64(), "last":bounded(item,"highlighted_at",128)}),
        "tags" => {
            let name = bounded(item,"name",512);
            if name.is_empty() { return None; }
            json!({"title":name, "url":format!("{SERVICE}/tags/{}",sdk::encode_component(&name))})
        }
        _ => return None,
    })
}

fn render(state: &Value, command: &str, error: Option<&str>) -> Value {
    let (_, title) = route(command).expect("browse command");
    let search = text(state,"query");
    let lowered = search.to_lowercase();
    let revision = state["revision"].as_u64().unwrap_or_default();
    let offset = state["offset"].as_u64().unwrap_or_default() as usize;
    let mut actions = vec![action("refresh","Refresh","Action")];
    if state["next"].is_number() { actions.push(action("next","Next Page","Action")); }
    if state["previous"].is_number() { actions.push(action("previous","Previous Page","Action")); }
    if state["page"].as_u64().unwrap_or(1) > 1 { actions.push(action("home","First Page","Action")); }
    if !state["bookId"].is_null() { actions.push(action("back","Back to Library","Action")); }
    if offset > 0 { actions.push(action("earlier","Previous Results on This Page","Action")); }
    let mut matching = state["items"].as_array().into_iter().flatten().enumerate()
        .filter(|(_,item)| ["title","author","note","highlight","tags"].iter().any(|key| text(item,key).to_lowercase().contains(&lowered)));
    let visible: Vec<_> = matching.by_ref().skip(offset).take(50).collect();
    if matching.next().is_some() { actions.push(action("later","More Results on This Page","Action")); }
    let global: Vec<_> = actions.iter().map(|a| text(a,"id").to_owned()).collect();
    let mut rows = Vec::new();
    for (index, item) in visible {
        let mut ids = Vec::new();
        for (kind, label, action_kind, available) in [
            ("drill","Browse Source Highlights","Action",command=="books"),
            ("open","Open in Browser","Action.OpenInBrowser",target(item).is_some()),
            ("copy","Copy Highlight","Action.CopyToClipboard",command=="highlights"),
        ] {
            if available {
                let id = format!("{kind}:{revision}:{index}");
                actions.push(action(&id,label,action_kind));
                ids.push(id);
            }
        }
        ids.extend(global.iter().cloned());
        let count = item["count"].as_u64().map(|count| count.to_string()).unwrap_or_default();
        let content = if command == "highlights" {
            format!("{}\n\n{}",plain_markdown(text(item,"highlight")),plain_markdown(text(item,"note")))
        } else { plain_markdown(text(item,"note")) };
        rows.push(row(&format!("item-{revision}-{index}"),text(item,"title"),text(item,"author"),&ids,vec![
            detail(&content,&[("Author",text(item,"author")),("Category",text(item,"category")),
                ("Tags",text(item,"tags")),("Highlights",&count),("Last Highlight",text(item,"last"))])
        ]));
    }
    if rows.is_empty() {
        rows.push(row("status",error.unwrap_or("No results"),"", &global,vec![]));
    }
    let title = if state["bookId"].is_number() { format!("Highlights in {}",text(state,"bookTitle")) } else { title.to_owned() };
    let control = (command == "books").then(|| dropdown("category",text(state,"category"),CATEGORIES));
    let result = list(&title,search,actions,rows,control);
    if let Some(error) = error { toast(result,false,error) } else { result }
}

fn target(item: &Value) -> Option<String> {
    if let Some(url) = web_url(text(item,"url")).filter(|url| url.origin().ascii_serialization() == SERVICE) {
        return Some(url.to_string());
    }
    let book = item["book"].as_u64()?;
    let id = item["id"].as_u64()?;
    Some(format!("{SERVICE}/bookreview/{book}?highlight={id}"))
}

struct Readwise;

impl Extension for Readwise {
    fn id(&self) -> &'static str { "com.tezbar.native.readwise" }
    fn version(&self) -> &'static str { env!("CARGO_PKG_VERSION") }
    fn commands(&self) -> &'static [&'static str] { COMMANDS }

    fn handle<'a>(&'a self, ctx: &'a ExtensionContext, command: &'a str, operation: &'a str, payload: &'a Value, state: &'a mut Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if operation == "extension:run-command" {
                if let Some(path) = match command { "dailyreview" => Some("dailyreview"), "library" => Some("everything"), _ => None } {
                    open(ctx,&format!("{SERVICE}/{path}")).await?;
                    return Ok(sdk::no_view("Opened Readwise"));
                }
                *state = json!({"prefs":payload["preferences"]});
                let error = fetch(state,command,1).await.err();
                return Ok(render(state,command,error.as_deref()));
            }
            let current = if state["bookId"].is_number() { "highlights" } else { command };
            if operation == "extension:search-text-changed" {
                state["query"] = json!(bounded(payload,"searchText",512));
                state["offset"] = json!(0);
                return Ok(render(state,current,None));
            }
            if operation != "extension:invoke-action" { return Ok(sdk::unchanged()); }
            let id = text(payload,"actionId");
            let mut draft = state.clone();
            let mut destination = current;
            let page = match id {
                "refresh" => state["page"].as_u64().unwrap_or(1),
                "next" | "previous" => state[id].as_u64().ok_or("Page is unavailable")?,
                "home" => 1,
                "back" if current == "highlights" && command == "books" => {
                    destination = command;
                    draft["bookId"] = Value::Null;
                    draft["query"] = json!("");
                    state["libraryPage"].as_u64().unwrap_or(1)
                }
                "category" if current == "books" => {
                    let category = text(&payload["formValues"],"value");
                    if !CATEGORIES.iter().any(|(key,_)| *key == category) { return Err("Unknown category".into()); }
                    draft["category"] = json!(category);
                    1
                }
                "later" | "earlier" => {
                    let offset = state["offset"].as_u64().unwrap_or_default();
                    state["offset"] = json!(if id == "later" { (offset + 50).min(1000) } else { offset.saturating_sub(50) });
                    return Ok(render(state,current,None));
                }
                _ => {
                    let (kind, index) = id.split_once(':').ok_or("Unknown Readwise action")?;
                    let (revision,index) = index.split_once(':').ok_or("Invalid result action")?;
                    if revision.parse::<u64>().ok() != state["revision"].as_u64() {
                        return Err("Result action expired".into());
                    }
                    let row = state["items"].get(index.parse::<usize>().map_err(|_| "Invalid result")?).ok_or("Missing result")?;
                    match kind {
                        "open" => { open(ctx,&target(row).ok_or("No Readwise link")?).await?; return Ok(sdk::unchanged()); }
                        "copy" if current == "highlights" => {
                            copy(ctx,text(row,"highlight")).await?;
                            return Ok(toast(sdk::unchanged(),true,"Highlight copied"));
                        }
                        "drill" if current == "books" => {
                            destination = "highlights";
                            draft["bookId"] = row["id"].clone();
                            draft["bookTitle"] = row["title"].clone();
                            draft["libraryPage"] = state["page"].clone();
                            draft["query"] = json!("");
                            1
                        }
                        _ => return Err("Unknown result action".into()),
                    }
                }
            };
            match fetch(&mut draft,destination,page).await {
                Ok(()) => { *state = draft; Ok(render(state,destination,None)) }
                Err(error) => Ok(render(state,current,Some(&error))),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_visible_replies::serve(Readwise).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
