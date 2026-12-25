//! Memo: saves copied text and links to Notion, to a chosen page or again to the last one.
use crate::{
    html, secrets,
    shared::{self, confirm, entered, field, form, list, remark, row, say, step, Step},
};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{self, Body, Request},
};

const API: &str = "https://api.notion.com/v1";
const VERSION: &str = "2026-03-11";
const CONNECTIONS: &str = "https://www.notion.so/profile/integrations";
const SECRETS: &str = "notion";
const STORE: &str = "memo";
/// Notion takes at most this many UTF-16 units in one piece of text.
const PIECE: usize = 2000;
const REJECTED: &str = "Notion did not accept the token. Connect again with a current one.";

// ---- Notion ----

async fn call(token: &str, method: Method, path: &str, body: &Value) -> Result<Value, String> {
    let mut tries = 0;
    loop {
        tries += 1;
        let mut request = Request::new(method.clone(), format!("{API}/{path}")).bearer(token).header("Notion-Version", VERSION);
        request.body = Body::Json(body.clone());
        let reply = request.timeout(20).send().await?;
        // A refused request was not carried out, so sending it again cannot save the text twice.
        let wait = reply.header("retry-after").and_then(|text| text.parse::<u64>().ok()).unwrap_or(1);
        if reply.status == 429 && tries < 3 && wait <= 3 {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            continue;
        }
        if reply.status == 401 {
            return Err(REJECTED.into());
        }
        if reply.status == 404 {
            return Err("Notion no longer finds that page. Check that it is shared with your connection.".into());
        }
        if matches!(reply.status, 400 | 403 | 409) {
            let reason = reply.json().map(|body| shared::show(&body["message"])).unwrap_or_default();
            return Err(if reason.is_empty() { format!("Notion refused the request (HTTP {})", reply.status) } else { format!("Notion: {reason}") });
        }
        return reply.success()?.json();
    }
}

fn plain(rich: &Value) -> String {
    let text: String = list(rich).iter().filter_map(|part| part["plain_text"].as_str()).collect();
    ui::clean_line(&text, 300)
}

/// A page, or a database that takes new pages, from a search result.
fn target(raw: &Value) -> Option<Value> {
    let id = raw["id"].as_str().filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))?;
    if raw["in_trash"] == true || raw["archived"] == true {
        return None;
    }
    let properties = raw["properties"].as_object();
    let titled = properties.and_then(|all| all.iter().find(|(_, property)| property["type"] == "title"));
    let (kind, title) = match raw["object"].as_str()? {
        "page" => ("page", titled.map(|(_, property)| plain(&property["title"])).unwrap_or_default()),
        "data_source" => ("database", plain(&raw["title"])),
        _ => return None,
    };
    Some(json!({
        "id": id,
        "kind": kind,
        "title": if title.is_empty() { "Untitled".into() } else { title },
        "icon": raw["icon"]["emoji"].as_str().unwrap_or("📄"),
        "property": titled.map_or("title", |(name, _)| name.as_str()),
    }))
}

async fn search(token: &str, query: &str) -> Result<Vec<Value>, String> {
    let mut body = json!({"page_size": 25, "sort": {"direction": "descending", "timestamp": "last_edited_time"}});
    if !query.trim().is_empty() {
        body = json!({"page_size": 25, "query": query.trim()});
    }
    let reply = call(token, Method::POST, "search", &body).await?;
    if !reply["results"].is_array() {
        return Err("Notion returned an answer that could not be read".into());
    }
    Ok(list(&reply["results"]).iter().filter_map(target).collect())
}

/// Cuts text into pieces that Notion accepts, never inside a character.
fn pieces(text: &str) -> Vec<String> {
    let (mut out, mut piece, mut size) = (vec![], String::new(), 0);
    for c in text.chars() {
        if size + c.len_utf16() > PIECE {
            out.push(std::mem::take(&mut piece));
            size = 0;
        }
        piece.push(c);
        size += c.len_utf16();
    }
    if !piece.is_empty() {
        out.push(piece);
    }
    out.truncate(100);
    out
}

/// The address, when the whole text is one.
fn as_link(text: &str) -> Option<String> {
    let text = text.trim();
    if text.contains(char::is_whitespace) { None } else { web::safe_link(text) }
}

fn rich(text: &str, link: Option<&str>) -> Vec<Value> {
    let link = link.map(|url| json!({"url": url}));
    pieces(text).into_iter().map(|piece| json!({"type": "text", "text": {"content": piece, "link": link}})).collect()
}

fn paragraph(text: &str) -> Value {
    json!({"object": "block", "type": "paragraph", "paragraph": {"rich_text": rich(text, as_link(text).as_deref())}})
}

/// The path, method and body that save the text.
fn request(target: &Value, text: &str, title: &str) -> (Method, String, Value) {
    let id = ui::text(target, "id");
    if target["kind"] != "database" {
        return (Method::PATCH, format!("blocks/{id}/children"), json!({"children": [paragraph(text)]}));
    }
    let mut children = vec![paragraph(text)];
    if let Some(link) = as_link(text) {
        children.push(json!({"object": "block", "type": "bookmark", "bookmark": {"url": link}}));
    }
    let first_line = text.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
    let title = if title.is_empty() { shared::clip(&ui::clean_line(first_line, 1000), 100) } else { title.to_owned() };
    let mut properties = serde_json::Map::new();
    properties.insert(ui::text(target, "property").to_owned(), json!({"title": rich(&title, None)}));
    let body = json!({"parent": {"type": "data_source_id", "data_source_id": id}, "properties": properties, "children": children});
    (Method::POST, "pages".into(), body)
}

async fn save(ctx: &ExtensionContext, token: &str, target: &Value, text: &str, title: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("There is no text to save".into());
    }
    let (method, path, body) = request(target, text, title);
    call(token, method, &path, &body).await?;
    let (name, kept) = (ui::text(target, "title").to_owned(), target.clone());
    let remembered = sdk::update_store(ctx, STORE, move |saved| {
        *saved = json!({"last": kept});
        Ok(())
    });
    // The text is in Notion already; only the shortcut to this page is missing.
    Ok(match remembered.await {
        Ok(_) => format!("Saved to {name}"),
        Err(_) => format!("Saved to {name}, but the page could not be remembered"),
    })
}

// ---- Screens ----

fn connect_view(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.submit("Connect", "connect", Value::Null),
        view.action("Open Notion Connections", "open", CONNECTIONS),
    ];
    let steps = "1. Open the connections page of Notion and create an internal connection.\n2. In its settings, give it access to the pages you want to save to.\n3. Copy its secret token and paste it here.";
    let fields = vec![
        remark("Connect Notion", steps),
        field("PasswordField", "token", "Token", "", "ntn_…"),
        remark("", "The token is stored encrypted on this computer."),
    ];
    shared::finish(state, view, "Connect Notion", form(&actions, fields))
}

/// The form with the text. `last` is the page it goes to, when that is already known.
fn note_view(state: &mut Value, last: Option<&Value>) -> Value {
    let mut view = ui::View::default();
    let screen = shared::top(state);
    let mut actions = vec![];
    if let Some(last) = last {
        actions.push(view.submit("Save", "save-last", last.clone()));
        actions.push(view.submit("Choose Another Page", "choose", Value::Null));
    } else {
        actions.push(view.submit("Choose a Page", "choose", Value::Null));
    }
    actions.push(view.action("Disconnect Notion", "disconnect", Value::Null));
    let place = last.map_or("Next, choose a page or a database.".into(), |last| {
        let what = if last["kind"] == "database" { "a new page in" } else { "the end of" };
        format!("Goes to {what} {} {}", ui::text(last, "icon"), ui::text(last, "title"))
    });
    let fields = vec![
        remark("Notion", &place),
        field("TextArea", "content", "Text", ui::text(&screen, "text"), "The copied text appears here"),
        field("TextField", "title", "Page Title", ui::text(&screen, "title"), "Optional, only for a new page in a database"),
    ];
    let title = if last.is_some() { "Save to Last Notion Page" } else { "Save to Notion" };
    shared::finish(state, view, title, form(&actions, fields))
}

fn page_row(view: &mut ui::View, target: &Value, prefix: &str) -> Value {
    let database = target["kind"] == "database";
    let title = if database { "Save as New Page" } else { "Append to Page" };
    let actions = [view.action(title, "save", target.clone()), view.action("Refresh", "refresh", Value::Null)];
    let kind = if database { "Database" } else { "Page" };
    row(&format!("{prefix}{}", ui::text(target, "id")), ui::text(target, "title"), "", ui::text(target, "icon"), &[kind.into()], &actions)
}

async fn pages_view(ctx: &ExtensionContext, state: &mut Value, token: &str) -> CoreResult {
    let query = shared::query(state);
    let found = match search(token, &query).await {
        Ok(found) => found,
        Err(reason) => {
            let mut view = ui::View::default();
            let mut actions = vec![view.action("Refresh", "refresh", Value::Null)];
            if reason == REJECTED {
                actions.insert(0, view.action("Connect Again", "disconnect", Value::Null));
            }
            return Ok(shared::notice(state, view, "Could Not Load Your Pages", &reason, &actions, None));
        }
    };
    let last = if query.is_empty() { sdk::read_store(ctx, STORE).await?["last"].clone() } else { Value::Null };
    let mut view = ui::View::default();
    if found.is_empty() && !last.is_object() {
        let actions = [view.action("Refresh", "refresh", Value::Null), view.action("Open Notion Connections", "open", CONNECTIONS)];
        let text = "Only pages that are shared with your connection appear here. Change that in its access settings in Notion.";
        return Ok(shared::notice(state, view, "No Pages Found", text, &actions, None));
    }
    let mut sections = vec![];
    if last.is_object() {
        sections.push(ui::section("Last Used", vec![page_row(&mut view, &last, "last-")]));
    }
    let rows: Vec<Value> = found.iter().map(|target| page_row(&mut view, target, "")).collect();
    if !rows.is_empty() {
        sections.push(ui::section(if query.is_empty() { "Recently Edited" } else { "Pages" }, rows));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search pages and databases"}), sections);
    Ok(shared::finish(state, view, "Choose a Page", root))
}

async fn token(ctx: &ExtensionContext) -> Result<String, String> {
    Ok(ui::text(&secrets::load(ctx, SECRETS).await?, "token").to_owned())
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let token = token(ctx).await?;
    if token.is_empty() {
        return Ok(connect_view(state));
    }
    let screen = shared::top(state);
    match ui::text(&screen, "screen") {
        "pages" => pages_view(ctx, state, &token).await,
        "last" => {
            let last = sdk::read_store(ctx, STORE).await?["last"].clone();
            Ok(note_view(state, Some(&last).filter(|last| last.is_object())))
        }
        _ => Ok(note_view(state, None)),
    }
}

async fn connect(ctx: &ExtensionContext, payload: &Value) -> Result<(), String> {
    let token = entered(payload, "token");
    if token.is_empty() || token.len() > 500 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Paste the whole secret token of your Notion connection".into());
    }
    search(&token, "").await?;
    secrets::update(ctx, SECRETS, move |saved| {
        *saved = json!({"token": token});
        Ok(())
    })
    .await
}

/// The title of the page behind a copied address, when the user has not typed one.
async fn title_for(text: &str, typed: String) -> String {
    match as_link(text) {
        Some(link) if typed.is_empty() => shared::page(&link, 3).await.map(|source| html::title(&source)).unwrap_or_default(),
        _ => typed,
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut root = json!({"screen": if command == "save_to_last" { "last" } else { "note" }, "text": "", "title": ""});
    if op == "extension:run-command" {
        // Without a text on the clipboard the form simply starts empty.
        let copied = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
        let copied = ui::bounded(copied.as_str().unwrap_or_else(|| ui::text(&copied, "text")), 100_000);
        root = json!({"screen": root["screen"], "text": copied.trim(), "title": ""});
    }
    let (verb, data) = match step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { .. } => return show(ctx, state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    match verb.as_str() {
        "connect" => {
            connect(ctx, payload).await?;
            Ok(say(show(ctx, state).await?, "Notion is connected"))
        }
        "disconnect" => {
            let question = "The saved token is removed from this computer. Your pages in Notion stay.";
            if !confirm(ctx, "Disconnect Notion?", question, "Disconnect").await? {
                return Ok(sdk::unchanged());
            }
            secrets::update(ctx, SECRETS, |saved| {
                *saved = json!({});
                Ok(())
            })
            .await?;
            show(ctx, state).await
        }
        "choose" => {
            let text = entered(payload, "content");
            if text.is_empty() {
                return Err("There is no text to save".into());
            }
            let title = title_for(&text, ui::clean_line(&entered(payload, "title"), 300)).await;
            shared::change_top(state, &json!({"text": text, "title": title}));
            shared::push(state, json!({"screen": "pages", "q": "", "text": text, "title": title}));
            show(ctx, state).await
        }
        "save" | "save-last" => {
            let screen = shared::top(state);
            let (text, title) = if verb == "save" {
                (ui::text(&screen, "text").to_owned(), ui::text(&screen, "title").to_owned())
            } else {
                let text = entered(payload, "content");
                let typed = ui::clean_line(&entered(payload, "title"), 300);
                let title = if data["kind"] == "database" { title_for(&text, typed).await } else { typed };
                (text, title)
            };
            let said = save(ctx, &token(ctx).await?, &data, &text, &title).await?;
            if verb == "save-last" {
                return Ok(ui::hud(&said));
            }
            shared::pop(state);
            Ok(say(show(ctx, state).await?, &said))
        }
        _ => show(ctx, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_results_become_targets() {
        let page = json!({"object": "page", "id": "ab-1", "icon": {"type": "emoji", "emoji": "🐪"},
            "properties": {"Tags": {"type": "multi_select"}, "Имя": {"type": "title", "title": [{"plain_text": "Моя "}, {"plain_text": "страница"}]}}});
        assert_eq!(target(&page).unwrap(), json!({"id": "ab-1", "kind": "page", "title": "Моя страница", "icon": "🐪", "property": "Имя"}));
        let database = json!({"object": "data_source", "id": "c2", "title": [], "icon": null, "properties": {"Name": {"type": "title"}}});
        assert_eq!(target(&database).unwrap(), json!({"id": "c2", "kind": "database", "title": "Untitled", "icon": "📄", "property": "Name"}));
        for odd in [json!(null), json!({"object": "page"}), json!({"object": "user", "id": "a"}), json!({"object": "page", "id": "../x"}), json!({"object": "page", "id": "a", "in_trash": true})] {
            assert_eq!(target(&odd), None, "{odd}");
        }
    }

    #[test]
    fn long_text_is_cut_between_characters() {
        let text = "🙂".repeat(1500);
        let parts = pieces(&text);
        assert_eq!(parts.iter().map(|part| part.encode_utf16().count()).collect::<Vec<_>>(), [2000, 1000]);
        assert_eq!(parts.concat(), text);
        assert!(pieces("").is_empty());
    }

    #[test]
    fn links_and_text_are_saved_differently() {
        let page = json!({"id": "a", "kind": "page"});
        let (method, path, body) = request(&page, "Привет\nмир", "ignored");
        assert_eq!((method, path.as_str()), (Method::PATCH, "blocks/a/children"));
        assert_eq!(body["children"][0]["paragraph"]["rich_text"][0]["text"], json!({"content": "Привет\nмир", "link": null}));
        let database = json!({"id": "d", "kind": "database", "property": "Name"});
        let (method, path, body) = request(&database, "https://a.b/c", "A page");
        assert_eq!((method, path.as_str()), (Method::POST, "pages"));
        assert_eq!(body["parent"], json!({"type": "data_source_id", "data_source_id": "d"}));
        assert_eq!(body["properties"]["Name"]["title"][0]["text"]["content"], "A page");
        assert_eq!(body["children"][1]["bookmark"]["url"], "https://a.b/c");
        let (_, _, body) = request(&database, "\n first line \nsecond", "");
        assert_eq!(body["properties"]["Name"]["title"][0]["text"]["content"], "first line");
        assert_eq!(body["children"].as_array().unwrap().len(), 1);
        assert_eq!(as_link("see https://a.b"), None);
    }
}
