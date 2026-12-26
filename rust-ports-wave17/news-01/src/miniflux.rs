//! Miniflux: entries, categories and subscriptions of the server in the settings.
//!
//! The API key goes only to that server and only in a header. Nothing follows a redirect with it.
use crate::kit::{self, text, After, App, Choice, Errors, Fault, Page, Row, View};
use crate::net::{self, Service};
use crate::html;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

/// The entries of the last visit, shown before the first search.
const STORE: &str = "latest-entries";
/// More entries than this make the command slow, as the original warns too.
const MOST: u64 = 200;
const LOOK: &str = "Look in Miniflux before you try again.";
const STATUSES: [(&str, &str); 4] = [("all", "All"), ("unread", "Unread"), ("read", "Read"), ("starred", "Starred")];
const EVERY_CATEGORY: &str = "showAll";

/// Id and label of the checkboxes and of the text fields among the advanced options.
const SWITCHES: [(&str, &str); 4] =
    [("crawler", "Fetch original content"), ("fetch_via_proxy", "Fetch via Proxy"), ("ignore_http_cache", "Ignore HTTP cache"), ("disabled", "Disable")];
const TEXTS: [(&str, &str, &str); 7] = [
    ("user_agent", "Override Default User Agent", "Custom user agent for the feed"),
    ("username", "Feed Username", ""),
    ("password", "Feed Password", ""),
    ("scraper_rules", "Scraper Rules", "List of scraper rules"),
    ("rewrite_rules", "Rewrite Rules", "List of rewrite rules"),
    ("blocklist_rules", "Block Rules", ""),
    ("keeplist_rules", "Keep Rules", ""),
];

struct Miniflux;

struct Server {
    base: String,
    token: String,
    service: Service,
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let base = net::server(payload, "baseUrl", "Miniflux", "https://reader.example.com")?;
        let how = "Create a key in Miniflux under Settings, API Keys and enter it in the extension settings.";
        let token = kit::token(payload, "apiKey", "API Key", how)?;
        let service = Service { name: "Miniflux", reason: |answer| answer["error_message"].as_str().map(str::to_owned), secret: token.clone() };
        Ok(Self { base, token, service })
    }

    fn request(&self, method: Method, path: &str, body: Option<&Value>) -> web::Request {
        let mut request = net::at(&self.base, method, path).header("X-Auth-Token", self.token.as_str()).limit(16_000_000).timeout(30);
        if let Some(body) = body {
            request.body = web::Body::Json(body.clone());
        }
        request
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.service.read(|| self.request(Method::GET, path, None)).await
    }

    async fn put(&self, path: &str, body: Option<Value>) -> Result<(), Fault> {
        self.service.once(self.request(Method::PUT, path, body.as_ref()), LOOK).await.map(drop)
    }

    async fn mark(&self, ids: &[u64]) -> Result<(), Fault> {
        self.put("/v1/entries", Some(json!({"entry_ids": ids, "status": "read"}))).await
    }

    /// Entries, and how many there are in all.
    async fn entries(&self, query: &[(&str, &str)]) -> Result<(Vec<Value>, u64), Fault> {
        let answer = self.get(&net::address("/v1/entries", query)).await?;
        // No entries at all can be written as null.
        if !answer["entries"].is_array() && !(answer.is_object() && answer["entries"].is_null()) {
            return Err(self.service.strange());
        }
        let total = answer["total"].as_u64().unwrap_or(0);
        let rows = kit::aside_work(move || {
            let all = kit::array(&answer["entries"]);
            let room = (6_000_000 / all.len().max(1)).min(60_000);
            all.iter().filter_map(|value| entry(value, room)).collect::<Vec<_>>()
        });
        Ok((rows.await?, total))
    }

    async fn categories(&self) -> Result<Vec<Value>, Fault> {
        let answer = self.get("/v1/categories").await?;
        let list = answer.as_array().ok_or_else(|| self.service.strange())?;
        let named = list.iter().filter_map(|value| Some(json!({"id": value["id"].as_u64()?, "title": kit::line(text(value, "title"))})));
        Ok(named.take(1000).collect())
    }
}

fn markdown(content: &str, address: &str) -> String {
    let base = Url::parse(address).or_else(|_| Url::parse("https://invalid.example/"));
    base.map(|base| html::Converter { base: &base }.page(html::page(content).tree.root())).unwrap_or_default()
}

fn entry(value: &Value, room: usize) -> Option<Value> {
    let (id, feed) = (value["id"].as_u64()?, &value["feed"]);
    let title = kit::line(text(value, "title"));
    Some(json!({
        "id": id, "title": if title.is_empty() { "Untitled".to_owned() } else { title }, "url": text(value, "url"),
        "status": if text(value, "status") == "read" { "read" } else { "unread" }, "starred": value["starred"] == true,
        "feed": kit::line(text(feed, "title")), "category": kit::line(text(&feed["category"], "title")),
        "body": ui::bounded(&markdown(text(value, "content"), text(value, "url")), room),
    }))
}

/// How many entries to ask for: what the setting says, or `usual`.
fn limit(payload: &Value, name: &str, usual: Option<u64>) -> Result<Option<u64>, Fault> {
    let raw = kit::pref(payload, name);
    if raw.is_empty() {
        return Ok(usual);
    }
    let number = raw.parse::<u64>().ok().filter(|number| *number > 0);
    let wrong = || Fault::setup("Check the Number of Entries", "The number of entries in the extension settings has to be a whole number from 1 up.");
    number.map(|number| Some(number.min(MOST))).ok_or_else(wrong)
}

/// Whether an entry passes the dropdown of the search.
fn passes(entry: &Value, status: &str) -> bool {
    match status {
        "starred" => entry["starred"] == true,
        "read" | "unread" => text(entry, "status") == status,
        _ => true,
    }
}

/// Changes one field of an entry wherever the screen shows it.
fn amend(screen: &mut Value, id: u64, field: &str, value: &Value) {
    let rows = screen.get_mut("rows").and_then(Value::as_array_mut).into_iter().flatten();
    for row in rows {
        if row["id"] == id {
            row[field] = value.clone();
        }
    }
    if screen["entry"]["id"] == id {
        screen["entry"][field] = value.clone();
    }
}

fn find(screen: &Value, id: &Value) -> Option<Value> {
    kit::array(&screen["rows"]).iter().chain([&screen["entry"]]).find(|entry| entry["id"].is_u64() && entry["id"] == *id).cloned()
}

/// The actions of an entry. `page` holds the ids for "Mark Page as Read".
fn controls(view: &mut View, screen: &Value, entry: &Value, page: Option<&Value>) -> Vec<String> {
    let (id, starred) = (&entry["id"], entry["starred"] == true);
    let mut ids = vec![view.action("Open in Browser with Original URL", "open", text(entry, "url"))];
    if text(screen, "kind") != "read" {
        ids.push(view.action("Read the Original Content", "read", id.clone()));
    }
    ids.push(view.action("Mark as Read", "mark", id.clone()));
    kit::shortcut(view, &["opt"], "m");
    if let Some(page) = page {
        ids.push(view.action("Mark Page as Read", "mark-page", page.clone()));
        kit::shortcut(view, &["opt", "shift"], "m");
    }
    ids.push(view.action(if starred { "Unstar" } else { "Star" }, "star", id.clone()));
    kit::shortcut(view, &["opt"], "s");
    ids.push(view.action("Save to Readwise Reader", "save", text(entry, "url")));
    kit::shortcut(view, &["opt"], "r");
    let place = if text(entry, "status") == "read" { "history" } else { "unread" };
    ids.push(view.action("Open in Miniflux", "open", format!("{}/{place}/entry/{id}", text(screen, "base"))));
    ids.push(view.action("Refresh All Feeds", "refresh-feeds", Value::Null));
    ids
}

fn icon(entry: &Value) -> Value {
    kit::glyph(if entry["starred"] == true { "★" } else { "¶" })
}

fn search(screen: &Value, view: &mut View) -> Page {
    let status = text(screen, "status");
    let (rows, more) = kit::chosen(screen, |entry| passes(entry, status));
    let mut items = vec![];
    for entry in rows {
        let actions = controls(view, screen, entry, None);
        items.push(Row { id: &entry["id"].to_string(), title: text(entry, "title"), icon: icon(entry), accessories: vec![kit::note(text(entry, "feed"))], actions, ..Row::default() }.build());
    }
    let again = kit::refresh(view);
    let asked = !text(screen, "query").trim().is_empty();
    let children = if items.is_empty() {
        let (title, hint) = match (asked, status) {
            (true, "all" | "") => ("No Results Found", "Try different words."),
            (true, _) => ("No Results Found", "Try different words, or choose All beside the search field."),
            _ => ("Search Your Feeds", "Type what you are looking for."),
        };
        vec![ui::empty("List.EmptyView", title, hint, &[again])]
    } else if asked {
        let total = screen["total"].as_u64().unwrap_or(0);
        vec![ui::section(&if total == 1 { "1 result found".into() } else { format!("{total} results found") }, items)]
    } else {
        vec![ui::section("Latest Entries", items)]
    };
    Page::new("Search Entries", kit::list(children, kit::searched("Search your Miniflux feeds", screen, more)))
}

/// The category in the dropdown, if it still exists.
fn category(screen: &Value) -> &str {
    let wanted = text(screen, "category");
    if kit::array(&screen["categories"]).iter().any(|title| title == wanted) { wanted } else { EVERY_CATEGORY }
}

fn recent(screen: &Value, view: &mut View) -> Page {
    let (category, query) = (category(screen), text(screen, "query"));
    let (rows, more) = kit::chosen(screen, |entry| {
        (category == EVERY_CATEGORY || text(entry, "category") == category) && kit::fits(query, &format!("{} {}", text(entry, "title"), text(entry, "feed")))
    });
    let page = json!(rows.iter().map(|entry| &entry["id"]).collect::<Vec<_>>());
    let room = kit::room(rows.len());
    let mut items = vec![];
    for entry in rows {
        let actions = controls(view, screen, entry, Some(&page));
        let mut item = Row { id: &entry["id"].to_string(), title: text(entry, "title"), icon: icon(entry), actions, ..Row::default() }.build();
        let body = format!("## {}\n\n{}", ui::escape_markdown(text(entry, "title")), text(entry, "body"));
        kit::aside(&mut item, &ui::bounded(&body, room), &[]);
        items.push(item);
    }
    let again = [kit::refresh(view), view.action("Refresh All Feeds", "refresh-feeds", Value::Null)];
    let items = kit::rows_or(items, "No Unread Entries", "Nothing new, or nothing that matches the search and the category.", &again);
    let mut root = kit::list(items, kit::searched("Search your Miniflux feeds", screen, more));
    root["props"]["isShowingDetail"] = json!(true);
    Page::new("Recent Entries", root)
}

fn article(screen: &Value, view: &mut View) -> Page {
    let entry = &screen["entry"];
    let note = text(screen, "note");
    let note = if note.is_empty() { String::new() } else { format!("> {}\n\n", ui::escape_markdown(note)) };
    let body = [text(screen, "body"), text(entry, "body")].into_iter().find(|body| !body.is_empty()).unwrap_or("*This entry has no text.*");
    let markdown = format!("## {}\n\n{note}{body}", ui::escape_markdown(text(entry, "title")));
    Page::new(text(entry, "title"), kit::detail(&markdown, &[], controls(view, screen, entry, None)))
}

fn find_form(screen: &Value, view: &mut View) -> Page {
    let options: Vec<Value> = kit::array(&screen["categories"]).iter().map(|one| json!([one["id"].to_string(), text(one, "title")])).collect();
    let last = text(screen, "category");
    let known = options.iter().find(|one| one[0] == last).or(options.first()).map_or(Value::Null, |one| one[0].clone());
    let fields = vec![
        kit::input("url", "URL", screen, "", "https://domain.tld/"),
        kit::field("Dropdown", "category_id", "Category", screen, known, json!({"options": options})),
    ];
    Page::new("Subscribe to Feed", kit::form(fields, vec![view.submit("Find a Feed", "discover", Value::Null)]))
}

fn subscribe_form(screen: &Value, view: &mut View) -> Page {
    let feeds = kit::array(&screen["feeds"]);
    let options: Vec<Value> = feeds.iter().map(|feed| json!([text(feed, "url"), text(feed, "label")])).collect();
    let first = options.first().map_or(Value::Null, |one| one[0].clone());
    let advanced = screen["advanced"] == true;
    let switch = json!({"label": "Enable Advanced Options", "value": advanced, "actionId": kit::live(view, "advanced")});
    let mut fields = vec![
        kit::describe("Found", &kit::count(feeds.len(), "feed")),
        kit::field("Dropdown", "feed_url", "Choose a Feed", screen, first, json!({"options": options})),
        kit::field("Checkbox", "enableAdvance", "", screen, json!(advanced), switch),
    ];
    if advanced {
        fields.push(ui::node("Form.Separator", json!({}), vec![]));
        fields.extend(SWITCHES.iter().map(|(id, label)| kit::field("Checkbox", id, "", screen, json!(false), json!({"label": label}))));
        for (id, title, placeholder) in TEXTS {
            let kind = if id == "password" { "PasswordField" } else { "TextField" };
            fields.push(kit::field(kind, id, title, screen, json!(""), json!({"placeholder": placeholder})));
        }
    }
    Page::new("Subscribe to Feed", kit::form(fields, vec![view.submit("Subscribe", "subscribe", Value::Null)]))
}

async fn discover(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let address = kit::entry(payload, "url").to_owned();
    let mut errors: Errors = vec![];
    if web::safe_link(&address).is_none() {
        errors.push(("url".into(), "Enter a full address, such as https://domain.tld/".into()));
    }
    kit::check(screen, errors)?;
    let server = Server::new(payload)?;
    // It only looks for feeds, so asking twice does no harm.
    let body = json!({"url": address});
    let answer = server.service.read(|| server.request(Method::POST, "/v1/discover", Some(&body)).timeout(45)).await?;
    let mut feeds: Vec<Value> = vec![];
    for feed in kit::array(&answer) {
        let url = text(feed, "url");
        if web::safe_link(url).is_some() && !feeds.iter().any(|other| other["url"] == url) {
            feeds.push(json!({"url": url, "title": kit::line(text(feed, "title")), "label": kit::line(&format!("{url} ({})", text(feed, "type")))}));
        }
    }
    feeds.truncate(200);
    if feeds.is_empty() {
        return Err(Fault::titled("No Feeds Found", "Miniflux found no feed at this address."));
    }
    let category = kit::entry(payload, "category_id").to_owned();
    kit::remember(ctx, "category", json!(category)).await?;
    Ok(After::Push(json!({"kind": "subscribe", "feeds": feeds, "category": category})))
}

async fn subscribe(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    // The app keeps what is in the field; the password needs no second place.
    if let Some(values) = screen["values"].as_object_mut() {
        values.remove("password");
    }
    let wanted = kit::entry(payload, "feed_url");
    let feed = kit::array(&screen["feeds"]).iter().find(|feed| text(feed, "url") == wanted).ok_or("Choose one of the feeds")?;
    let mut body = json!({"feed_url": wanted});
    if let Ok(category) = text(screen, "category").parse::<u64>() {
        body["category_id"] = json!(category);
    }
    if screen["advanced"] == true {
        for (id, _) in SWITCHES {
            body[id] = json!(kit::ticked(payload, id));
        }
        for (id, ..) in TEXTS {
            // Spaces can belong to a password.
            let value = if id == "password" { text(&payload["formValues"], id) } else { kit::entry(payload, id) };
            if !value.is_empty() {
                body[id] = json!(value);
            }
        }
    }
    let title = [text(feed, "title"), wanted].into_iter().find(|title| !title.is_empty()).unwrap_or_default().to_owned();
    let server = Server::new(payload)?;
    let request = server.request(Method::POST, "/v1/feeds", Some(&body)).timeout(60);
    let done = server.service.change(request, "Look at your feeds in Miniflux before you try again.").await;
    done.map_err(|mut fault| {
        // What Miniflux says about a feed could repeat its password.
        if let Some(password) = body["password"].as_str().filter(|password| password.len() > 3) {
            fault.message = fault.message.replace(password, "•••");
        }
        fault
    })?;
    Ok(After::Done("Subscribed".into(), title))
}

/// Readwise answers with 201 for something new and with 200 for something it already has.
async fn save(payload: &Value, address: &str) -> Result<After, Fault> {
    let how = "To save entries to Readwise Reader, get a token from readwise.io/access_token and enter it in the extension settings.";
    let token = kit::token(payload, "readwiseToken", "Readwise Access Token", how)?;
    let address = web::safe_link(address).ok_or("This entry has no address that could be saved")?;
    let service = Service { name: "Readwise", reason: |answer| answer["detail"].as_str().map(str::to_owned), secret: token.clone() };
    let request = web::Request::post("https://readwise.io/api/v3/save/", json!({"url": address})).header("Authorization", format!("Token {token}")).timeout(30);
    let reply = service.once(request, "Look in Readwise Reader before you try again.").await?;
    Ok(if reply.status == 200 { After::Said("Already Saved".into(), "Readwise Reader has this entry already".into()) } else { After::Said("Saved".into(), "Sent to Readwise Reader".into()) })
}

impl App for Miniflux {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "search" => json!({"kind": "search", "server": true, "status": "all"}),
            "read-recent-entries" => json!({"kind": "recent", "local": true}),
            _ => json!({"kind": "find"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "subscribe" {
            screen["advanced"] = json!(kit::remembered(ctx, "advanced").await.as_deref() == Some("yes"));
            return Ok(());
        }
        let server = Server::new(payload)?;
        screen["base"] = json!(server.base);
        match text(screen, "kind") {
            "search" => {
                let query = text(screen, "query").trim().to_owned();
                if query.is_empty() {
                    let kept = sdk::read_store(ctx, STORE).await.unwrap_or_default();
                    // Another server was in the settings when these were kept.
                    screen["rows"] = if kept["base"] == screen["base"] { kept["rows"].clone() } else { json!([]) };
                    return Ok(());
                }
                let limit = limit(payload, "searchLimit", None)?.map(|limit| limit.to_string());
                let mut pairs = vec![("search", query.as_str())];
                pairs.extend(limit.as_deref().map(|limit| ("limit", limit)));
                let (rows, total) = server.entries(&pairs).await?;
                (screen["rows"], screen["total"]) = (Value::Array(rows), json!(total));
            }
            "recent" => {
                let limit = limit(payload, "feedLimit", Some(30))?.unwrap_or(30).to_string();
                let pairs = [("status", "unread"), ("direction", "desc"), ("limit", limit.as_str())];
                let (entries, categories) = tokio::join!(server.entries(&pairs), server.categories());
                let (rows, _) = entries?;
                // Without the list of categories, those of the entries are still a choice.
                let mut titles: Vec<String> = match categories {
                    Ok(all) => all.iter().map(|one| text(one, "title").to_owned()).collect(),
                    Err(_) => rows.iter().map(|row| text(row, "category").to_owned()).collect(),
                };
                titles.sort_by_key(|title| title.to_lowercase());
                titles.dedup();
                titles.retain(|title| !title.is_empty());
                screen["categories"] = json!(titles);
                let kept = json!({"base": server.base, "rows": rows});
                screen["rows"] = Value::Array(rows);
                // Losing this only means that the search starts empty.
                let keep = move |store: &mut Value| {
                    *store = kept;
                    Ok(())
                };
                let _ = sdk::update_store(ctx, STORE, keep).await;
            }
            "read" => {
                let (id, url) = (screen["entry"]["id"].to_string(), text(&screen["entry"], "url").to_owned());
                let content = match server.get(&format!("/v1/entries/{id}/fetch-content")).await {
                    Ok(answer) => text(&answer, "content").to_owned(),
                    Err(fault) if fault.settings => return Err(fault),
                    Err(fault) => {
                        screen["note"] = json!(format!("The original article could not be loaded, so this is the text of the feed. {}", fault.message));
                        return Ok(());
                    }
                };
                (screen["note"], screen["body"]) = (Value::Null, json!(kit::aside_work(move || markdown(&content, &url)).await?));
                if let Some(id) = screen["entry"]["id"].as_u64().filter(|_| text(&screen["entry"], "status") != "read") {
                    match server.mark(&[id]).await {
                        Ok(()) => amend(screen, id, "status", &json!("read")),
                        Err(fault) => screen["note"] = json!(format!("This entry could not be marked as read. {}", fault.message)),
                    }
                }
            }
            _ => {
                screen["categories"] = Value::Array(server.categories().await?);
                screen["category"] = json!(kit::remembered(ctx, "category").await.unwrap_or_default());
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "search" => search(screen, view),
            "recent" => recent(screen, view),
            "read" => article(screen, view),
            "subscribe" => subscribe_form(screen, view),
            _ => find_form(screen, view),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let (tooltip, key, selected, options) = match text(screen, "kind") {
            "search" => ("Filter by Status", "status", text(screen, "status"), kit::options(&STATUSES)),
            "recent" => {
                let mut options = kit::options(&[(EVERY_CATEGORY, "All")]);
                options.extend(kit::array(&screen["categories"]).iter().filter_map(Value::as_str).map(|title| (title.to_owned(), title.to_owned())));
                ("Filter by Category", "category", category(screen), options)
            }
            _ => return None,
        };
        Some(Choice { tooltip, key, selected, reload: false, keep: None }.build(view, &options))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "discover" => return discover(ctx, payload, screen).await,
            "subscribe" => return subscribe(payload, screen).await,
            "advanced" => {
                let on = kit::ticked(payload, "value");
                screen["advanced"] = json!(on);
                kit::remember(ctx, "advanced", json!(if on { "yes" } else { "no" })).await?;
                return Ok(After::Redraw);
            }
            "save" => return save(payload, data.as_str().unwrap_or_default()).await,
            "refresh-feeds" => {
                Server::new(payload)?.put("/v1/feeds/refresh", None).await?;
                return Ok(After::Said("Feeds Are Being Refreshed".into(), "New entries appear in a moment".into()));
            }
            "mark-page" => {
                let ids: Vec<u64> = kit::array(&data).iter().filter_map(Value::as_u64).collect();
                Server::new(payload)?.mark(&ids).await?;
                return Ok(After::Changed("Marked as Read".into(), kit::count(ids.len(), "entry")));
            }
            _ => {}
        }
        let entry = find(screen, &data).ok_or_else(Fault::unknown)?;
        let (id, title) = (entry["id"].as_u64().unwrap_or(0), text(&entry, "title").to_owned());
        match verb {
            "read" => Ok(After::Push(json!({"kind": "read", "entry": entry}))),
            "mark" => {
                Server::new(payload)?.mark(&[id]).await?;
                if text(screen, "kind") == "recent" {
                    return Ok(After::Changed("Marked as Read".into(), title));
                }
                amend(screen, id, "status", &json!("read"));
                Ok(After::Said("Marked as Read".into(), title))
            }
            "star" => {
                // This turns the star over, so sending it twice would undo it.
                Server::new(payload)?.put(&format!("/v1/entries/{id}/bookmark"), None).await?;
                let starred = entry["starred"] != true;
                amend(screen, id, "starred", &json!(starred));
                Ok(After::Said(if starred { "Starred" } else { "Unstarred" }.into(), title))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

/// The commands without a view.
async fn at_once(ctx: &ExtensionContext, command: &str, payload: &Value) -> Result<Value, Fault> {
    if command == "open-miniflux" {
        let base = net::server(payload, "baseUrl", "Miniflux", "https://reader.example.com")?;
        ui::open_url(ctx, &base).await?;
        return Ok(sdk::no_view("Opened Miniflux"));
    }
    Server::new(payload)?.put("/v1/feeds/refresh", None).await?;
    Ok(sdk::no_view("Feeds are being refreshed"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if !matches!(command, "open-miniflux" | "refresh-all-feeds") {
        return kit::serve(&Miniflux, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    at_once(ctx, command, payload).await.map_err(|fault| fault.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_read_carefully() {
        let raw = json!({"id": 7, "title": "Ёж\u{202e}\n🦔", "url": "https://a.example/p/", "status": "unread", "starred": true, "content": "<p>Hi <b>you</b></p><img src='i.png'><script>x</script>", "feed": {"title": "F", "category": {"title": "C"}}});
        let read = entry(&raw, 1000).unwrap();
        assert_eq!((text(&read, "title"), text(&read, "body")), ("Ёж 🦔", "Hi **you**\n\n![](https://a.example/p/i.png)"));
        assert_eq!((text(&read, "feed"), text(&read, "category")), ("F", "C"));
        let bare = entry(&json!({"id": 1, "feed": null, "status": "removed"}), 10).unwrap();
        assert_eq!((text(&bare, "title"), text(&bare, "status")), ("Untitled", "unread"));
        for odd in [json!(null), json!({"id": "7"}), json!([])] {
            assert!(entry(&odd, 10).is_none());
        }
    }

    #[test]
    fn numbers_in_the_settings() {
        let ask = |raw: &str| limit(&json!({"preferences": {"n": raw}}), "n", Some(30));
        assert_eq!((ask("").unwrap(), ask(" 5 ").unwrap(), ask("99999").unwrap()), (Some(30), Some(5), Some(MOST)));
        for bad in ["0", "-1", "x", "1.5"] {
            assert!(ask(bad).unwrap_err().settings, "{bad}");
        }
    }

    #[test]
    fn a_change_reaches_every_copy() {
        let mut screen = json!({"rows": [{"id": 1, "starred": false}, {"id": 2, "starred": false}], "entry": {"id": 2, "starred": false}});
        amend(&mut screen, 2, "starred", &json!(true));
        assert_eq!(screen, json!({"rows": [{"id": 1, "starred": false}, {"id": 2, "starred": true}], "entry": {"id": 2, "starred": true}}));
        amend(&mut json!({}), 2, "starred", &json!(true));
        assert!(find(&screen, &Value::Null).is_none() && find(&json!({}), &Value::Null).is_none());
    }

    #[test]
    fn a_category_that_is_gone_shows_everything() {
        assert_eq!(category(&json!({"category": "Old", "categories": ["New"]})), EVERY_CATEGORY);
        assert_eq!(category(&json!({"category": "New", "categories": ["New"]})), "New");
        assert!(passes(&json!({"starred": true, "status": "read"}), "starred") && !passes(&json!({"status": "read"}), "unread"));
    }
}
