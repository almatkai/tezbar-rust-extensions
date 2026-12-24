//! Defuddle: the readable part of a web page as Markdown, with a short history.
mod markdown;
mod page;

use crate::{
    shared::{self, list},
    tab,
};
use chrono::{DateTime, Local};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const STORE: &str = "history";
const KEY: &str = "defuddle-markdown-history";
const MOST_KEPT: usize = 25;
const MOST_PAGE: usize = 12 * 1024 * 1024;
/// Characters drawn on screen. Copying and saving always use everything.
const DRAWN: usize = 200_000;
const MOST_IMAGES: usize = 8;

// ---------------------------------------------------------------- Loading

/// Turns the bytes of a page into text: byte order mark, header, then the page's own claim.
fn decoded(body: &[u8], content_type: &str) -> String {
    let after = |text: &str| -> Option<&'static encoding_rs::Encoding> {
        let (_, rest) = text.split_once("charset")?;
        let rest = rest.trim_start().strip_prefix('=')?.trim_start_matches(['"', '\'', ' ']);
        let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || "-_:.".contains(c))).unwrap_or(rest.len());
        encoding_rs::Encoding::for_label(&rest.as_bytes()[..end])
    };
    let head = String::from_utf8_lossy(&body[..body.len().min(2048)]).to_ascii_lowercase();
    let encoding = after(&content_type.to_ascii_lowercase()).or_else(|| after(&head)).unwrap_or(encoding_rs::UTF_8);
    encoding.decode(body).0.into_owned()
}

/// Whether a picture is known to be gone. Servers that refuse the question get the benefit
/// of the doubt.
async fn is_gone(address: String) -> bool {
    let reply = web::Request::new(Method::HEAD, address).allow_http().follow().timeout(4).limit(64 * 1024).send().await;
    reply.is_ok_and(|reply| matches!(reply.status, 404 | 410))
}

async fn without_missing_pictures(mut markdown: String, images: Vec<(String, String)>) -> String {
    let mut addresses: Vec<&String> = vec![];
    for (address, _) in &images {
        if !addresses.contains(&address) && addresses.len() < MOST_IMAGES {
            addresses.push(address);
        }
    }
    let checks: Vec<_> = addresses.into_iter().map(|a| (a.clone(), tokio::spawn(is_gone(a.clone())))).collect();
    let mut changed = false;
    for (address, check) in checks {
        if check.await.unwrap_or(false) {
            for (_, shown) in images.iter().filter(|(own, _)| *own == address) {
                markdown = markdown.replace(shown.as_str(), "");
                changed = true;
            }
        }
    }
    while changed && markdown.contains("\n\n\n") {
        markdown = markdown.replace("\n\n\n", "\n\n");
    }
    markdown.trim().to_owned()
}

/// Loads a page and makes a history entry of it.
async fn extract(url: &Url) -> CoreResult {
    let (reply, at) = shared::load(url, "text/html, application/xhtml+xml, text/plain;q=0.8, */*;q=0.5", MOST_PAGE, 30).await?;
    if !reply.ok() {
        return Err(match reply.status {
            404 | 410 => "There is no page at this address".into(),
            401 | 403 => format!("The website refused access (HTTP {})", reply.status),
            429 => "The website is limiting requests. Try again in a moment.".into(),
            status => format!("The website answered with HTTP {status}"),
        });
    }
    let kind = reply.header("content-type").unwrap_or("text/html").to_ascii_lowercase();
    let text = decoded(&reply.body, &kind);
    let host = at.host_str().unwrap_or_default().trim_start_matches("www.").to_owned();
    let article = if kind.contains("html") || text.trim_start().starts_with('<') {
        let at = at.clone();
        shared::compute(move || page::read(&text, &at)).await??
    } else if kind.starts_with("text/") && !text.trim().is_empty() {
        let markdown = if kind.contains("markdown") || at.path().ends_with(".md") { text } else { shared::fenced("", text.trim_end()) };
        let title = at.path_segments().and_then(|mut s| s.rfind(|p| !p.is_empty())).map_or(host.clone(), shared::unescaped);
        page::Article { title, words: markdown.split_whitespace().count(), markdown, ..Default::default() }
    } else {
        return Err("This address is not a web page with text".into());
    };
    let markdown = without_missing_pictures(article.markdown, article.images).await;
    Ok(json!({
        "id": shared::new_id(), "url": at.as_str(), "title": article.title, "markdown": markdown,
        "createdAt": shared::now_ms(), "author": article.author, "domain": host, "wordCount": article.words,
    }))
}

// ---------------------------------------------------------------- History

async fn history(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The history could not be read")?;
    Ok(list(&store[KEY]).to_vec())
}

/// Changes the history. A page that is already there is replaced.
async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        if !store[KEY].is_array() {
            store[KEY] = json!([]);
        }
        if let Some(items) = store[KEY].as_array_mut() {
            edit(items);
        }
        Ok(())
    })
    .await
    .map(drop)
}

async fn keep(ctx: &ExtensionContext, item: Value) -> Result<(), String> {
    change(ctx, move |items| {
        items.retain(|old| old["url"] != item["url"]);
        items.insert(0, item);
        items.truncate(MOST_KEPT);
    })
    .await
}

// ---------------------------------------------------------------- Screens

fn when(item: &Value) -> String {
    let time = item["createdAt"].as_i64().and_then(DateTime::from_timestamp_millis);
    time.map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// The first screen of Get Markdown: addresses that are at hand.
fn pick(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").trim().to_owned();
    let mut row = |id: &str, title: &str, about: &str, verb: &str, data: Value| {
        let action = view.action("Extract and View Markdown", verb, data);
        ui::list_item(id, title, about, None, vec![action])
    };
    let mut rows = vec![];
    if let Some(url) = shared::web_url(&query) {
        rows.push(row("typed", "Extract Markdown", url.as_str(), "extract", json!(url.as_str())));
    } else if query.is_empty() {
        for (index, found) in list(&state["suggested"]).iter().enumerate() {
            let title = format!("Extract from {}", ui::text(found, "source"));
            rows.push(row(&format!("suggested-{index}"), &title, ui::text(found, "url"), "extract", found["url"].clone()));
        }
        rows.push(row("tab", "Extract from Browser Tab", "The page open in the front browser window", "tab", Value::Null));
    } else {
        rows.push(shared::nothing("Not a web address", "Type or paste a full address, such as https://example.com/article", &[]));
    }
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Type or paste a web address", "__hasServerSearch": true, "filtering": false, "searchText": query}),
        rows,
    );
    state["screen"] = json!("pick");
    shared::finish(view, state, "Get Markdown", root)
}

fn history_actions(view: &mut ui::View, id: &Value) -> [String; 2] {
    [view.action("Remove from History", "remove", id.clone()), view.action("Clear History", "clear", Value::Null)]
}

fn recent(state: &mut Value, items: &[Value]) -> Value {
    let mut view = ui::View::default();
    let rows = items.iter().map(|item| {
        let id = &item["id"];
        let mut actions = vec![
            view.action("View Markdown", "view", id.clone()),
            view.action("Copy Markdown", "copy", id.clone()),
            view.action("Save Markdown to Downloads", "save", id.clone()),
            view.action("Open in Browser", "open", id.clone()),
        ];
        actions.extend(history_actions(&mut view, id));
        let title = Some(ui::text(item, "title")).filter(|t| !t.is_empty()).unwrap_or(ui::text(item, "url"));
        ui::list_item(ui::text(item, "id"), title, ui::text(item, "url"), Some(&when(item)), actions)
    });
    let rows: Vec<Value> = rows.collect();
    let children = if rows.is_empty() {
        vec![shared::nothing("No recent pages", "Pages you extract with Get Markdown are kept here", &[])]
    } else {
        vec![ui::section("Recent Markdown", rows)]
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search by title or address"}), children);
    state["screen"] = json!("recent");
    state["item"] = Value::Null;
    shared::finish(view, state, "Recent Markdown", root)
}

fn detail(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let item = state["item"].clone();
    let id = &item["id"];
    let shown = state["details"] == true;
    let mut actions = vec![
        view.action("Copy Markdown", "copy", id.clone()),
        view.action("Save Markdown to Downloads", "save", id.clone()),
        view.action("Open in Browser", "open", id.clone()),
        view.action(if shown { "Hide Details" } else { "Show Details" }, "details", Value::Null),
        view.action("Extract Again", "extract", item["url"].clone()),
    ];
    actions.extend(history_actions(&mut view, id));
    let text = ui::text(&item, "markdown");
    let cut = shared::cut(text, DRAWN);
    let note = if cut.len() < text.len() { "\n\n---\n\nThe page is longer. Copy or save it to see everything." } else { "" };
    let title = ui::text(&item, "title");
    let markdown = format!("# {}\n\n{cut}{note}", ui::escape_markdown(title));
    let back = view.callback("back", Value::Null);
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    if shown {
        let url = ui::text(&item, "url");
        let mut rows = vec![shared::label("Title", title), shared::link("URL", &shared::cut(url, 200), url)];
        rows.extend([("Author", "author"), ("Domain", "domain")].into_iter().filter_map(|(label, key)| {
            Some(ui::text(&item, key)).filter(|t| !t.is_empty()).map(|text| shared::label(label, text))
        }));
        rows.push(shared::label("Words", &item["wordCount"].as_u64().unwrap_or_default().to_string()));
        rows.push(shared::label("Extracted", &when(&item)));
        root["metadata"] = shared::metadata(rows);
    }
    state["screen"] = json!("detail");
    shared::finish(view, state, &shared::cut(title, 80), root)
}

fn failed(state: &mut Value, url: &str, reason: &str) -> Value {
    let mut view = ui::View::default();
    let actions = vec![
        view.action("Try Again", "extract", url),
        view.action("Open in Browser", "open-url", url),
        view.action("Copy URL", "copy-text", url),
    ];
    let back = view.callback("back", Value::Null);
    let markdown = format!("# Could not extract this page\n\n{}\n\n{}", ui::escape_markdown(reason), ui::escape_markdown(url));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    state["screen"] = json!("failed");
    shared::finish(view, state, "Get Markdown", root)
}

async fn open(ctx: &ExtensionContext, state: &mut Value, url: &str) -> Value {
    let answer = async { extract(&Url::parse(url).map_err(|_| "Invalid address")?).await };
    match shared::within(60, answer).await {
        Err(reason) => failed(state, url, &reason),
        Ok(item) => {
            state["item"] = item.clone();
            let reply = detail(state);
            match keep(ctx, item).await {
                Ok(()) => reply,
                Err(_) => shared::with_toast(reply, "The page could not be added to the history", false),
            }
        }
    }
}

// ---------------------------------------------------------------- Commands

/// Only text that clearly is an address is suggested, not every word with a dot.
fn suggestion(text: Option<String>) -> Option<String> {
    let text = text?;
    let start = text.trim_start().get(..8).unwrap_or_default().to_ascii_lowercase();
    let clear = start.starts_with("http://") || start.starts_with("https://") || start.starts_with("www.");
    shared::web_url(&text).filter(|_| clear).map(String::from)
}

async fn start(ctx: &ExtensionContext, state: &mut Value, payload: &Value) -> CoreResult {
    let typed = ui::text(&payload["argumentValues"], "url").trim();
    if !typed.is_empty() {
        let url = shared::web_url(typed).ok_or("Type a web address, such as https://example.com/article")?;
        return Ok(open(ctx, state, url.as_str()).await);
    }
    let mut suggested: Vec<Value> = vec![];
    if let Some(url) = suggestion(shared::selected_text(ctx).await) {
        suggested.push(json!({"source": "Selected Text", "url": url}));
    }
    if let Some(url) = suggestion(shared::clipboard_text(ctx).await).filter(|url| suggested.iter().all(|s| s["url"] != url.as_str())) {
        suggested.push(json!({"source": "Clipboard", "url": url}));
    }
    state["suggested"] = json!(suggested);
    Ok(pick(state))
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    Ok(match ui::text(state, "screen") {
        "recent" => recent(state, &history(ctx).await?),
        "detail" => detail(state),
        _ => pick(state),
    })
}

/// The entry an action belongs to: the page on screen, or one from the history.
async fn entry(ctx: &ExtensionContext, state: &Value, id: &Value) -> CoreResult {
    if !id.is_null() && state["item"]["id"] == *id {
        return Ok(state["item"].clone());
    }
    let found = history(ctx).await?.into_iter().find(|item| item["id"] == *id);
    found.ok_or_else(|| "This page is no longer in the history".into())
}

async fn forget(ctx: &ExtensionContext, state: &mut Value, all: bool, id: Value) -> CoreResult {
    let (question, detail, button) = match all {
        true => ("Clear the history?", "All extracted pages are removed from the list.", "Clear"),
        false => ("Remove this page from the history?", "The page itself is not changed.", "Remove"),
    };
    if !shared::confirm(ctx, question, detail, button).await? {
        return Ok(sdk::unchanged());
    }
    change(ctx, move |items| items.retain(|item| !all && item["id"] != id)).await?;
    let reply = match state["recent"] == true {
        true => recent(state, &history(ctx).await?),
        false => detail_or_pick(state),
    };
    Ok(shared::with_toast(reply, if all { "History cleared" } else { "Removed from the history" }, true))
}

fn detail_or_pick(state: &mut Value) -> Value {
    if state["item"].is_object() { detail(state) } else { pick(state) }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN if command == "recent-markdown" => {
            *state = json!({"recent": true, "screen": "recent"});
            show(ctx, state).await
        }
        shared::RUN => {
            *state = json!({"query": ui::text(payload, "searchText")});
            start(ctx, state, payload).await
        }
        shared::SEARCH if state["screen"] == "pick" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 4096));
            Ok(pick(state))
        }
        shared::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return show(ctx, state).await };
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "extract" => Ok(open(ctx, state, text).await),
                "tab" => {
                    let url = shared::web_url(&tab::current().await?).ok_or("The browser is not showing a web page")?;
                    Ok(open(ctx, state, url.as_str()).await)
                }
                "view" => {
                    state["item"] = entry(ctx, state, &data).await?;
                    Ok(detail(state))
                }
                "copy" => {
                    let item = entry(ctx, state, &data).await?;
                    ui::copy_text(ctx, ui::text(&item, "markdown"), "Copied the Markdown").await
                }
                "save" => {
                    let item = entry(ctx, state, &data).await?;
                    let text = format!("{}\n", ui::text(&item, "markdown"));
                    let name = shared::save_download(shared::file_stem(ui::text(&item, "title"), "page"), "md", text.into_bytes()).await?;
                    Ok(ui::toast(&format!("Saved {name} to Downloads"), "", true))
                }
                "open" => ui::open_url(ctx, ui::text(&entry(ctx, state, &data).await?, "url")).await,
                "open-url" => ui::open_url(ctx, text).await,
                "copy-text" => ui::copy_text(ctx, text, "Copied").await,
                "details" => {
                    state["details"] = json!(state["details"] != true);
                    Ok(detail(state))
                }
                "remove" | "clear" => forget(ctx, state, verb == "clear", data).await,
                "back" if state["recent"] == true => Ok(recent(state, &history(ctx).await?)),
                "back" => Ok(pick(state)),
                _ => show(ctx, state).await,
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_in_other_encodings_are_read() {
        let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode("<meta charset=\"windows-1251\">Привет");
        assert!(decoded(&bytes, "text/html").ends_with("Привет"));
        assert!(decoded(&bytes, "text/html; charset=windows-1251").ends_with("Привет"));
        assert_eq!(decoded("🙂".as_bytes(), "text/html"), "🙂");
        assert_eq!(decoded(b"", "text/html; charset="), "");
    }

    #[test]
    fn only_clear_addresses_are_suggested() {
        let read = |text: &str| suggestion(Some(text.to_owned()));
        assert_eq!(read(" https://example.com/a\n").as_deref(), Some("https://example.com/a"));
        assert_eq!(read("www.example.com").as_deref(), Some("https://www.example.com/"));
        for other in ["example.com", "see https://example.com", "", "привет 🙂", "http"] {
            assert_eq!(read(other), None, "{other}");
        }
    }
}
